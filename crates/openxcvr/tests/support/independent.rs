//! Fixture oracles. No unified bindings, plans, or results here.
use openxcvr::{
    core::{
        rev::{Family, Rev},
        transport::BufTransport,
    },
    CmisModule, Module, Sff8472Module, Sff8636Module,
};
use openxcvr_cmis::generated::union::CmisPage00hAdministrative;
use openxcvr_sff8472::mmap::Sff8472MmapTransport;
use openxcvr_sff8636::generated::{
    union::Sff8636Page00hUpperAdministrative, Sff8636Page02hUserEeprom,
};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub type Facts = Map<String, Value>;

/// Whether canonical JSON matches a golden. The goldens were written on Linux, where they
/// match byte for byte. A dBm value comes from the `log10` of the platform, which may give
/// another last digit elsewhere, so there a number may differ by 1e-12.
pub fn same_golden(got: &str, golden: &str) -> bool {
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) if x.is_f64() || y.is_f64() => {
                (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() <= 1e-12
            }
            (Value::Array(x), Value::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
            }
            (Value::Object(x), Value::Object(y)) => {
                x.len() == y.len()
                    && x.iter()
                        .all(|(key, x)| y.get(key).is_some_and(|y| same(x, y)))
            }
            _ => a == b,
        }
    }
    let node = |text| serde_json::from_str::<Value>(text);
    got == golden
        || !cfg!(target_os = "linux")
            && matches!((node(got), node(golden)), (Ok(a), Ok(b)) if same(&a, &b))
}

pub struct Fixture {
    pub family: Family,
    pub stem: PathBuf,
    pub golden: PathBuf,
    pub construction: PathBuf,
}

pub fn fixtures(family: Family) -> Vec<Fixture> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    let dir = root.join("fixtures").join(family_name(family));
    let mut stems = BTreeSet::new();
    for entry in fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let name = entry.unwrap().file_name();
        let name = name.to_str().expect("fixture filenames must be UTF-8");
        let Some(file) = name.strip_suffix(".bin") else {
            continue;
        };
        let (stem, label) = file
            .rsplit_once('.')
            .unwrap_or_else(|| panic!("{}/{name}: expected a labelled fixture", dir.display()));
        assert!(
            matches!(label, "lower" | "a0h" | "a2h")
                || label
                    .strip_prefix("page-")
                    .and_then(|s| s.strip_suffix('h'))
                    .is_some_and(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            "{}/{name}: unrecognized fixture label {label}",
            dir.display()
        );
        stems.insert(stem.to_owned());
    }
    assert!(!stems.is_empty(), "{}: no binary fixtures", dir.display());
    stems
        .into_iter()
        .map(|stem| Fixture {
            family,
            stem: dir.join(&stem),
            golden: root
                .join("golden")
                .join(family_name(family))
                .join(format!("{stem}.json")),
            construction: dir.join(format!("{stem}.construction.json")),
        })
        .collect()
}

pub fn family_name(family: Family) -> &'static str {
    match family {
        Family::Cmis => "cmis",
        Family::Sff8636 => "sff-8636",
        Family::Sff8472 => "sff-8472",
        _ => unreachable!("not a fixture family: {family:?}"),
    }
}

pub fn read_optional(path: &Path) -> Option<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => panic!("{}: {e}", path.display()),
    }
}

pub fn read_record(path: &Path) -> Option<Value> {
    read_optional(path).map(|bytes| {
        serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    })
}

impl Fixture {
    pub fn part(&self, label: &str) -> PathBuf {
        let stem = self.stem.file_name().unwrap().to_str().unwrap();
        self.stem.with_file_name(format!("{stem}.{label}.bin"))
    }

    fn read(&self, label: &str) -> Vec<u8> {
        let path = self.part(label);
        fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    pub fn revision_byte(&self) -> u8 {
        let (label, offset) = match self.family {
            Family::Sff8472 => ("a0h", 94),
            _ => ("lower", 1),
        };
        *self.read(label).get(offset).unwrap_or_else(|| {
            panic!(
                "{}: missing revision byte at {label}:{offset}",
                self.stem.display()
            )
        })
    }

    /// The current qualified SFF captures are revision markers with no
    /// assigned flags or nonzero codes. Assert the source bytes themselves;
    /// nonzero table rows are independently exercised by the public SFF tests.
    pub fn sff_application_result(&self) -> Option<Value> {
        match (self.family, self.revision_byte()) {
            (Family::Sff8472, edition @ (0x05 | 0x08 | 0x09 | 0x0a)) => {
                let a0 = self.read("a0h");
                assert_eq!(&a0[3..11], &[0; 8]);
                if edition != 0x05 {
                    assert_eq!(a0[36], 0); // Table 5-3, SFF-8024 00h unspecified
                }
                if edition >= 0x09 {
                    assert_eq!(a0[92] & 0x10, 0);
                    assert_eq!(self.read("a2h")[67], 0); // Table 9-11
                }
                Some(json!([]))
            }
            (Family::Sff8636, 0x09 | 0x0a) => {
                assert_eq!(&self.read("page-00h")[3..11], &[0; 8]); // Table 6-17
                assert_eq!(self.read("lower")[116], 0); // Table 6-14
                Some(json!([]))
            }
            _ => None,
        }
    }

    /// Classic on-wire descriptor tuples (not the old show/API representation).
    /// A missing continuation or a malformed list yields no complete oracle.
    pub fn classic_application_tuples(&self) -> Option<(u8, Vec<[u8; 4]>)> {
        if self.family != Family::Cmis
            || !matches!(self.revision_byte(), 0x30 | 0x40 | 0x50 | 0x51 | 0x52)
        {
            return None;
        }
        // CMIS 3.0 Tables 25/26/48; 4.0 Tables 8-12/13/39; 5.0 and
        // 5.1 Tables 8-16/19/52; 5.2 Tables 8-17/20/53.
        let lower = self.read("lower");
        let mut slots = Vec::new();
        let mut terminated = false;
        for start in (86..118).step_by(4) {
            if *lower.get(start)? == 0xff {
                terminated = true;
                break;
            }
            slots.push(lower.get(start..start + 3)?);
        }
        let upper;
        if !terminated && lower[2] & 0x80 == 0 {
            upper = read_optional(&self.part("page-01h"))?;
            for start in (223 - 128..251 - 128).step_by(4) {
                if *upper.get(start)? == 0xff {
                    break;
                }
                slots.push(upper.get(start..start + 3)?);
            }
        }
        if slots.is_empty() || slots.iter().any(|s| *s == [0, 0, 0]) {
            return None;
        }
        Some((
            lower[85],
            slots
                .iter()
                .map(|s| [s[0], s[1], s[2] >> 4, s[2] & 15])
                .collect(),
        ))
    }

    /// Connector byte in an address-zero flat capture, per the family memory map.
    pub fn connector_offset(&self) -> usize {
        match self.family {
            Family::Cmis => 203,    // Page 00h, upper memory.
            Family::Sff8636 => 130, // Page 00h, upper memory.
            Family::Sff8472 => 2,   // A0h base memory.
            _ => unreachable!(),
        }
    }

    pub fn connector_image(&self) -> Vec<u8> {
        match self.family {
            Family::Sff8472 => self.read("a0h"),
            _ => [self.read("lower"), self.read("page-00h")].concat(),
        }
    }

    /// Exact-edition media advertisements from the capture bytes, without
    /// consulting a generated reader, enum, binding or unified output.
    pub fn advertised_media(&self, edition: Rev) -> Option<(&'static str, Option<&'static str>)> {
        match (self.family, edition.major, edition.minor) {
            // CMIS 3.0 Table 25, 4.0 Table 8-12, 5.0–5.2 Tables 8-16/17,
            // 5.3/5.4 Table 8-20. Only the 03h family name changes in 5.3.
            (Family::Cmis, 3 | 4, 0) | (Family::Cmis, 5, 0..=4) => {
                let code = *self.read("lower").get(85)?;
                Some(match code {
                    0 => ("undefined", None),
                    1 => ("optical_interfaces_mmf", Some("optical_mmf")),
                    2 => ("optical_interfaces_smf", Some("optical_smf")),
                    3 if (edition.major, edition.minor) < (5, 3) => {
                        ("passive_copper_cables", Some("copper"))
                    }
                    3 => ("passive_and_linear_active_copper_cables", Some("copper")),
                    4 => ("active_cables", Some("active_cable")),
                    5 => ("base_t", Some("base_t")),
                    6..=0x3f => ("reserved_06_3f", None),
                    0x40..=0x8f => ("custom_40_8f", None),
                    0x90..=0xff => ("reserved_90_ff", None),
                })
            }
            // SFF-8636 2.11/2.12 Table 6-20. Earlier fixtures are not
            // interpreted using these editions unless the open is assumed.
            (Family::Sff8636, 2, 11 | 12) => {
                let code = *self.read("page-00h").get(147 - 128)? >> 4;
                let names = [
                    "nm850_vcsel",
                    "nm1310_vcsel",
                    "nm1550_vcsel",
                    "nm1310_fp",
                    "nm1310_dfb",
                    "nm1550_dfb",
                    "nm1310_eml",
                    "nm1550_eml",
                    "other_or_undefined",
                    "nm1490_dfb",
                    "copper_unequalized",
                    "copper_passive_equalized",
                    "copper_near_far_limiting_active_equalizers",
                    "copper_far_limiting_active_equalizers",
                    "copper_near_limiting_active_equalizers",
                    "copper_linear_active_equalizers",
                ];
                let class = match code {
                    8 => None,
                    0xa..=0xf => Some("copper"),
                    _ => Some("optical"),
                };
                Some((names[usize::from(code)], class))
            }
            // SFF-8472 12.3/12.4/12.5a Table 5-3. The applicable corpus
            // has zero advertisements or a cable flag. The explicitly
            // assumed 12.5 DAC fixture sets the active bit despite its stem.
            // Fail on new vectors; do not use
            // a copy of the decoder to derive their expected values.
            (Family::Sff8472, 12, 3..=5) => {
                let a0 = self.read("a0h");
                match (&a0[3..=10], a0[36]) {
                    ([0, 0, 0, 0, 0, 0, 0, 0], 0) => None,
                    ([0, 0, 0, 0, 0, 8, 0, 0], 0) => Some(("active_cable", Some("active_cable"))),
                    ([0, 0, 0, 0, 0, 4, 0, 0], 0) => Some(("passive_cable", Some("copper"))),
                    (bits, extended) => panic!(
                        "{} {}: no independent media expectation for {bits:02x?}, byte 36={extended:02x}",
                        self.stem.display(), edition.as_str()
                    ),
                }
            }
            _ => None,
        }
    }

    /// Exact-edition advertised power, calculated directly from the fixture.
    pub fn advertised_watts(&self, edition: Rev) -> Option<f64> {
        let byte = |label, offset| {
            let data = read_optional(&self.part(label))?;
            data.get(offset).copied()
        };
        match (self.family, edition.major, edition.minor) {
            // CMIS 3.0 Table 30; 4.0 Table 8-18; 5.0–5.4 §8.3.3.
            (Family::Cmis, 3 | 4, 0) | (Family::Cmis, 5, 0..=4) => {
                Some(f64::from(byte("page-00h", 201 - 128)?) / 4.0)
            }
            // SFF-8636 2.11/2.12 §6.2.9: nonzero reports, regardless of class.
            (Family::Sff8636, 2, 11 | 12) => match byte("lower", 107)? {
                0 => None,
                n => Some(f64::from(n) / 10.0),
            },
            // SFF-8472 12.4/12.5a Tables 8-3 and 9-11: byte 66 is a
            // PL4 advertisement, not part of the external-calibration polynomial.
            (Family::Sff8472, 12, 4 | 5) => {
                let a0 = self.read("a0h");
                if a0[64] & 0x40 == 0 || a0[92] & 0x10 != 0 {
                    return None;
                }
                Some(f64::from(byte("a2h", 66)?) / 10.0)
            }
            _ => None,
        }
    }

    /// Exact-edition nominal optical transmitter wavelength in nm.
    pub fn nominal_wavelength_nm(&self, edition: Rev) -> Option<f64> {
        match self.family {
            Family::Cmis => cmis_wavelength_nm(
                &self.read("lower"),
                read_optional(&self.part("page-01h")).as_deref(),
                edition,
            ),
            Family::Sff8472 => sff8472_wavelength_nm(&self.read("a0h"), edition),
            Family::Sff8636 => sff8636_wavelength_nm(&self.read("page-00h"), edition),
            _ => unreachable!(),
        }
    }

    #[allow(deprecated)]
    fn adapter(&self, unspecified: bool, context: &str) -> Box<dyn Module> {
        match self.family {
            Family::Cmis => Box::new(
                CmisModule::from_bytes(&[self.read("lower"), self.read("page-00h")].concat())
                    .unwrap_or_else(|e| panic!("{context}: CMIS Module adapter: {e}")),
            ),
            Family::Sff8636 => {
                let transport =
                    BufTransport::from_slice(&[self.read("lower"), self.read("page-00h")].concat());
                // The undetected adapter retains the legacy family evidence
                // for a module that did not declare a compliance revision.
                Box::new(if unspecified {
                    Sff8636Module::new(transport)
                } else {
                    Sff8636Module::open(transport)
                        .unwrap_or_else(|e| panic!("{context}: SFF-8636 Module adapter: {e}"))
                })
            }
            Family::Sff8472 => {
                let transport =
                    Sff8472MmapTransport::from_files(self.part("a0h"), self.part("a2h"))
                        .unwrap_or_else(|e| panic!("{context}: SFF-8472 capture transport: {e}"));
                Box::new(if unspecified {
                    Sff8472Module::new(transport)
                } else {
                    Sff8472Module::open(transport)
                        .unwrap_or_else(|e| panic!("{context}: SFF-8472 Module adapter: {e}"))
                })
            }
            _ => unreachable!(),
        }
    }

    pub fn adapter_identity(&self, unspecified: bool, context: &str) -> Facts {
        let module = self.adapter(unspecified, context);
        let raw = module
            .identifier()
            .unwrap_or_else(|e| panic!("{context}: Module::identifier: {e}"));
        let vendor = module
            .vendor_info()
            .unwrap_or_else(|e| panic!("{context}: Module::vendor_info: {e}"));
        let [a, b, c] = vendor.oui;
        let mut facts = Facts::from_iter([
            ("identifier.raw".into(), json!(raw)),
            (
                "vendor_oui".into(),
                json!(format!("{a:02X}:{b:02X}:{c:02X}")),
            ),
            ("vendor_name".into(), text(&vendor.name)),
            ("part_number".into(), text(&vendor.part_number)),
            ("hardware_revision".into(), text(&vendor.rev)),
            ("serial_number".into(), text(&vendor.serial_number)),
            ("clei".into(), self.clei(context)),
        ]);
        date_members(
            &mut facts,
            &vendor.date_code,
            "Module::vendor_info",
            context,
        );
        facts
    }

    // Module::vendor_info does not expose CLEI. Reuse the family page readers
    // for CLEI's shared offsets and advertisement bits, not unified bindings.
    fn clei(&self, context: &str) -> Value {
        let upper = || page_bytes(self.read("page-00h"), &self.part("page-00h"));
        let bytes = match self.family {
            Family::Cmis => CmisPage00hAdministrative::decode(&upper()).clei_code,
            Family::Sff8636 => {
                let page = Sff8636Page00hUpperAdministrative::decode(&upper());
                // Option array index 8 is the Page 02h-provided bit (195.7).
                if !page.clei_present || !page.option_control_or_flag_support[8] {
                    return Value::Null;
                }
                let path = self.part("page-02h");
                let Some(data) = read_optional(&path) else {
                    return Value::Null; // Advertised but not supplied.
                };
                Sff8636Page02hUserEeprom::decode(&page_bytes(data, &path)).clei_code
            }
            Family::Sff8472 => return Value::Null, // Not defined in SFF-8472.
            _ => unreachable!(),
        };
        text(std::str::from_utf8(&bytes).unwrap_or_else(|e| {
            panic!("{context}: invalid CLEI ASCII {bytes:02X?} from family page reader: {e}")
        }))
    }
}

fn page_bytes(bytes: Vec<u8>, path: &Path) -> [u8; 128] {
    bytes.try_into().unwrap_or_else(|bytes: Vec<u8>| {
        panic!(
            "{}: expected 128 bytes, found {}",
            path.display(),
            bytes.len()
        )
    })
}

fn text(s: &str) -> Value {
    // A supplied, all-space or NUL-padded field is known blank, not an
    // unavailable oracle. Preserve leading spaces and nonblank characters.
    let s = s.trim_end_matches([' ', '\0']);
    if s.is_empty() {
        Value::Null
    } else {
        json!(s)
    }
}

fn date_members(facts: &mut Facts, date: &str, oracle: &str, context: &str) {
    assert!(
        date.is_ascii() && date.len() <= 8,
        "{context}: invalid date {date:?} from {oracle}"
    );
    for (index, key, base) in [(0, "year", 2000), (2, "month", 0), (4, "day", 0)] {
        let digits = date.get(index..).unwrap_or_default();
        let digits = &digits[..digits.len().min(2)];
        let expected = if text(digits).is_null() {
            Value::Null
        } else {
            assert!(
                digits.len() == 2 && digits.bytes().all(|b| b.is_ascii_digit()),
                "{context}: identity.date_code.{key}: invalid {digits:?} from {oracle}"
            );
            json!(base + digits.parse::<u64>().unwrap())
        };
        facts.insert(format!("date_code.{key}"), expected);
    }
    facts.insert(
        "date_code.lot".into(),
        text(date.get(6..).unwrap_or_default()),
    );
}

/// Independent SFF-8024 4.14 Table 4-3 expectations for the fixture corpus
/// and synthetic witnesses. A new fixture code needs its own expectation.
pub fn connector_entry(code: u8) -> (&'static str, Option<&'static str>) {
    let known = match code {
        0x00 => return ("unknown_or_unspecified", None),
        0x01 => "sc",
        0x07 => "lc",
        0x0c => "mpo_1x12",
        0x0e..=0x1f => return ("reserved_0e_1f", None),
        0x21 => "copper_pigtail",
        0x23 => "no_separable_connector",
        0x27 => "mpo_2x12",
        0x29..=0x7f => return ("reserved_29_7f", None),
        0x80..=0xff => return ("vendor_specific", None),
        _ => panic!("No independent connector expectation for code 0x{code:02X}"),
    };
    (known, Some(known))
}

pub fn golden_identity(golden: &Value, context: &str) -> Facts {
    let id = &golden["module"]["identifier"];
    let name = string(&id["name"], context);
    let mut facts = Facts::from_iter([
        (
            "identifier.raw".into(),
            json!(hex_byte(&id["raw"], "0x", context)),
        ),
        // These dispatchable SFF-8024 identifiers share their canonical spelling
        // between the family enum and the normalized form-factor enum.
        ("form_factor".into(), json!({"name": name, "unified": name})),
    ]);
    let identity = golden["identity"]
        .as_object()
        .unwrap_or_else(|| panic!("{context}: successful golden has no identity object"));
    for (key, concept) in [
        ("vendor_name", "vendor_name"),
        ("vendor_oui", "vendor_oui"),
        ("vendor_pn", "part_number"),
        ("vendor_rev", "hardware_revision"),
        ("vendor_sn", "serial_number"),
        ("clei", "clei"),
    ] {
        // A missing key is not evidence of blank bytes. For example, the
        // SFF-8472 goldens omit hardware revision; the Module adapter has it.
        if let Some(value) = identity.get(key) {
            let expected = if key == "vendor_oui" {
                json!(string(value, context)) // The golden already spells all three bytes.
            } else if value.is_null() {
                Value::Null
            } else {
                text(string(value, context))
            };
            facts.insert(concept.into(), expected);
        }
    }
    if let Some(date) = identity.get("date_code") {
        let date = string(date, context);
        date_members(&mut facts, date, "family golden", context);
        if date.len() <= 6 {
            facts.remove("date_code.lot"); // Only YYMMDD was recorded.
        }
    }
    facts
}

pub fn construction_identity(record: &Value, context: &str) -> Facts {
    let mut facts = record["expected_identity"]
        .as_object()
        .unwrap_or_else(|| panic!("{context}: construction record has no expected_identity object"))
        .clone();
    let page = if record["family"] == "sff-8472" {
        "a0h"
    } else {
        "lower"
    };
    let identifier = record["authored_fields"]
        .as_array()
        .and_then(|fields| {
            fields
                .iter()
                .find(|f| f["page"] == page && f["offset"] == 0)
        })
        .unwrap_or_else(|| panic!("{context}: construction record has no authored identifier"));
    facts.insert(
        "identifier.raw".into(),
        json!(hex_byte(&identifier["hex"], "", context)),
    );
    facts
}

fn string<'a>(value: &'a Value, context: &str) -> &'a str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{context}: expected a string, got {value}"))
}

fn hex_byte(value: &Value, prefix: &str, context: &str) -> u8 {
    let s = string(value, context);
    s.strip_prefix(prefix)
        .filter(|s| s.len() == 2)
        .and_then(|s| u8::from_str_radix(s, 16).ok())
        .unwrap_or_else(|| {
            panic!("{context}: expected a hex byte with prefix {prefix:?}, got {s:?}")
        })
}

/// Independent byte-level oracle for the A0h byte 19 interpretations in
/// SFF-8472 12.3/12.4/12.5a Tables 5-3/5-6 and §6.6 (Table 6-1 from 12.4).
/// This uses the printed byte/bit positions and multiplier table, not any
/// generated accessors, presence rules or unified bindings.
pub fn byte19_reaches(a0: &[u8], edition: (u8, u8)) -> (Option<f64>, Option<f64>) {
    if !matches!(edition, (12, 3..=5)) {
        return (None, None);
    }
    let optical_link = [0xfc, 0xe7, 0x77, 0xf3, 0x06, 0x70, 0x0d]
        .into_iter()
        .zip(&a0[3..=9])
        .any(|(mask, byte)| mask & byte != 0);
    let passive = a0[8] & 4 != 0 || a0[3] & 1 != 0;
    let active = a0[8] & 8 != 0 || a0[3] & 2 != 0;
    let copper = a0[6] & 4 != 0 || a0[9] & 0xf0 != 0;
    let electrical = a0[6] & 8 != 0 || a0[7] & 1 != 0 || a0[8] & 0x80 != 0;
    let extended = a0[36];
    // Table 5-3 points to SFF-8024 Table 4-4 for the extended code.
    let optical_pmd = matches!(extended, 0x02..=0x07 | 0x17);
    let optical_metres = || {
        (1..=254)
            .contains(&a0[19])
            .then(|| f64::from(a0[19]) * 10.0)
    };
    let base_nonoptical = passive || active || copper || electrical;
    if edition.1 == 3 {
        // Rev 12.3 has only the optical declaration and selects the extended
        // compliance code using byte 10 bit 1 (Table 5-3).
        let optical = if a0[10] & 2 == 0 {
            optical_link
        } else {
            optical_pmd
        };
        return (
            if optical && !base_nonoptical {
                optical_metres()
            } else {
                None
            },
            None,
        );
    }

    // Rev 12.4/12.5a use that bit for Fibre Channel Speed 2. Byte 36 is
    // independent: copper Ethernet PMDs contradict optical evidence but
    // do not, by themselves, identify a physical cable assembly.
    let extended_non_pluggable =
        matches!(extended, 0x01 | 0x08 | 0x0b..=0x0d | 0x16 | 0x18 | 0x19 | 0x1c..=0x1e);
    let om3 = if (optical_link || optical_pmd)
        && !base_nonoptical
        && !matches!(a0[2], 0x20..=0x22)
        && !extended_non_pluggable
    {
        optical_metres()
    } else {
        None
    };
    let cable = if passive && active {
        false
    } else {
        match extended {
            0x01 | 0x18 => !passive && a0[3] & 2 == 0 && !copper && !electrical,
            _ if optical_link || optical_pmd => false,
            0x08 | 0x19 => !passive,
            0x0b..=0x0d => true,
            _ => passive || active || copper,
        }
    };
    // Unlike the optical byte, both endpoint codes are exact under Table 6-1.
    let code = a0[19];
    let additional =
        cable.then(|| f64::from(code % 64) * [0.1, 1.0, 10.0, 100.0][usize::from(code / 64)]);
    (om3, additional)
}

// Nominal wavelength oracles. Byte locations, applicability and scales are
// transcribed from each edition's own section; nothing here reads a binding,
// a plan or a decoder result.

/// CMIS 3.0 §1.7.4.3, 4.0 §8.4.3 and 5.0–5.4 §8.4.3 with Tables 8-20/8-21:
/// paged memory (lower byte 2 bit 7 clear), media type MMF (01h) or SMF (02h),
/// Page 01h bytes 138-139 big-endian in units of 0.05 nm.
pub fn cmis_wavelength_nm(lower: &[u8], page_01h: Option<&[u8]>, edition: Rev) -> Option<f64> {
    if !matches!((edition.family, edition.major), (Family::Cmis, 3..=5)) {
        return None;
    }
    if lower[2] & 0x80 != 0 || !matches!(lower[85], 1 | 2) {
        return None;
    }
    let word = u16::from_be_bytes([*page_01h?.get(10)?, *page_01h?.get(11)?]);
    (word != 0).then(|| f64::from(word) / 20.0)
}

/// SFF-8472 Rev 12.3/12.4/12.5a §8.1: A0h byte 8 bits 2 (passive cable) and 3
/// (active cable) both clear; bytes 60-61 big-endian are the wavelength in nm.
pub fn sff8472_wavelength_nm(a0h: &[u8], edition: Rev) -> Option<f64> {
    if !matches!(
        (edition.family, edition.major, edition.minor),
        (Family::Sff8472, 12, 3..=5)
    ) {
        return None;
    }
    if a0h[8] & 0x0c != 0 {
        return None;
    }
    let word = u16::from_be_bytes([a0h[60], a0h[61]]);
    (word != 0).then(|| f64::from(word))
}

/// SFF-8636 Rev 2.11/2.12 §6.3.19 with Table 6-20 (byte 147 bits 7-4):
/// technologies 0-7 and 9 name an optical transmitter, for which bytes 186-187
/// big-endian are the wavelength in units of 0.05 nm. Code 8 is undefined and
/// A..F are copper cable, whose bytes are attenuation values instead.
pub fn sff8636_wavelength_nm(upper_00h: &[u8], edition: Rev) -> Option<f64> {
    if !matches!(
        (edition.family, edition.major, edition.minor),
        (Family::Sff8636, 2, 11 | 12)
    ) {
        return None;
    }
    if !matches!(upper_00h[147 - 128] >> 4, 0..=7 | 9) {
        return None;
    }
    let word = u16::from_be_bytes([upper_00h[186 - 128], upper_00h[187 - 128]]);
    (word != 0).then(|| f64::from(word) / 20.0)
}

/// The advertised power class, technology, wavelength tolerance and CDR facts.
/// Tolerance is in thousandths of a nanometre: five per wire unit, exactly.
/// `cdr` is Tx supported, Tx bypass, Rx supported, Rx bypass.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MediaDetails {
    pub power_class: Option<u64>,
    pub technology: Option<&'static str>,
    pub tolerance_nm: Option<u64>,
    pub cdr: [Option<bool>; 4],
}

/// The codes that CMIS Table 36 (3.0), 8-24 (4.0), 8-35 (5.0/5.1), 8-36 (5.2),
/// 8-40 (5.3) and 8-41 (5.4) and SFF-8636 Table 6-20 share, from code 0.
const TECHNOLOGIES: [Option<&str>; 16] = [
    Some("vcsel_850nm"),
    Some("vcsel_1310nm"),
    Some("vcsel_1550nm"),
    Some("fp_1310nm"),
    Some("dfb_1310nm"),
    Some("dfb_1550nm"),
    Some("eml_1310nm"),
    Some("eml_1550nm"),
    None,
    Some("dfb_1490nm"),
    Some("copper_unequalized"),
    Some("copper_passive_equalized"),
    Some("copper_limiting_active_near_far"),
    Some("copper_limiting_active_far"),
    Some("copper_limiting_active_near"),
    Some("copper_linear_active"),
];

fn tolerance(page: &[u8], offset: usize) -> Option<u64> {
    let word = u64::from(page[offset - 128]) * 256 + u64::from(page[offset - 127]);
    (word != 0).then_some(word * 5)
}

/// CMIS 00h:200 bits 7:5, 00h:212, 01h:140-141, 01h:161 and 01h:162 bits 1:0.
pub fn cmis_media_details(
    lower: &[u8],
    upper_00h: &[u8],
    page_01h: Option<&[u8]>,
    edition: Rev,
) -> MediaDetails {
    let code = upper_00h[212 - 128];
    let technology = match (code, (edition.major, edition.minor)) {
        (0x00..=0x0f, _) => TECHNOLOGIES[usize::from(code)],
        (0x10, (5, _)) => Some("tunable_c_band"),
        (0x11, (5, _)) => Some("tunable_l_band"),
        (0x12, (5, 3..)) => Some("copper_linear_active_near_far"),
        (0x13, (5, 3..)) => Some("copper_linear_active_far"),
        (0x14, (5, 3..)) => Some("copper_linear_active_near"),
        _ => None,
    };
    let mut details = MediaDetails {
        power_class: Some(u64::from(upper_00h[200 - 128] / 32) + 1),
        technology,
        ..MediaDetails::default()
    };
    if let Some(page) = page_01h.filter(|_| lower[2] < 0x80) {
        if matches!(lower[85], 1 | 2) {
            details.tolerance_nm = tolerance(page, 140);
        }
        for (side, byte) in [(0, page[161 - 128]), (2, page[162 - 128])] {
            details.cdr[side] = Some(byte % 2 == 1);
            details.cdr[side + 1] = (byte % 2 == 1).then_some(byte % 4 == 3);
        }
    }
    details
}

/// SFF-8636 Rev 2.11/2.12: byte 129 bits 3 (Tx) and 2 (Rx) of Table 6-16, byte
/// 147 bits 7:4 of Table 6-20 and bytes 188-189 of §6.3.20.
pub fn sff8636_media_details(upper_00h: &[u8], edition: Rev) -> MediaDetails {
    assert!(edition.major == 2 && matches!(edition.minor, 11 | 12));
    let code = upper_00h[147 - 128] / 16;
    let present = |bit| Some(bit_of(upper_00h[129 - 128], bit));
    MediaDetails {
        power_class: None,
        technology: TECHNOLOGIES[usize::from(code)],
        tolerance_nm: tolerance(upper_00h, 188).filter(|_| matches!(code, 0..=7 | 9)),
        cdr: [present(3), None, present(2), None],
    }
}

fn bit_of(byte: u8, index: u8) -> bool {
    byte / (1 << index) % 2 == 1
}

/// SFF-8024 Table 4-3 connectors that name an optical fibre end. SFF-8636
/// §6.3.3 takes connector identity from that table. Unknown, reserved,
/// vendor-specific, copper and "no separable connector" (23h) are absent.
const SFF8636_OPTICAL_CONNECTORS: &[u8] = &[
    0x01, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x24, 0x25, 0x26, 0x27, 0x28,
];

/// SFF-8636 Rev 2.11 and 2.12 §§6.3.9–6.3.12 with Tables 6-15 and 6-20.
/// Returns OM3, OM2, OM1 and OM4 metres. Page 00h is stored from byte 128.
/// This reads the printed bytes and scales; it does not call a decoder.
pub fn sff8636_fibre_reaches(
    upper_00h: &[u8],
    edition: Rev,
) -> (Option<f64>, Option<f64>, Option<f64>, Option<f64>) {
    if !matches!(
        (edition.family, edition.major, edition.minor),
        (Family::Sff8636, 2, 11 | 12)
    ) {
        return (None, None, None, None);
    }
    let connector = upper_00h[130 - 128];
    let tech = upper_00h[147 - 128] >> 4;
    let separable = SFF8636_OPTICAL_CONNECTORS.contains(&connector);
    // Table 6-20: 0–7 and 9 name a laser. 8 is other/undefined. A–F are copper.
    let optical = matches!(tech, 0..=7 | 9);
    let om = |byte, scale| (separable && optical && byte != 0).then(|| f64::from(byte) * scale);
    let om4_byte = upper_00h[146 - 128];
    (
        om(upper_00h[143 - 128], 2.0),
        om(upper_00h[144 - 128], 1.0),
        om(upper_00h[145 - 128], 1.0),
        // §6.3.12: OM4 is the separable 850 nm VCSEL case only. 0 is unspecified
        // and 255 means longer than 508 m, so neither is an exact length.
        (separable && tech == 0 && om4_byte != 0 && om4_byte != 255)
            .then(|| f64::from(om4_byte) * 2.0),
    )
}

/// SFF-8636 Rev 2.11 and 2.12 §6.3.12 with Tables 6-15 and 6-20.
/// Returns physical cable assembly length in metres. Page 00h starts at 128.
/// SFF-8636 Rev 2.11 and 2.12 §6.3.8 with Table 6-15, and INF-8074i Rev 1.0
/// Length (9µm)-km. Returns exact metres from page 00h byte 142. 0 is
/// unspecified, 1 covers 0–1 km, and 255 is greater than 254 km.
pub fn sff8636_smf_reach(upper_00h: &[u8], edition: Rev) -> Option<f64> {
    if !matches!(
        (edition.family, edition.major, edition.minor),
        (Family::Sff8636, 2, 11 | 12)
    ) {
        return None;
    }
    let connector = upper_00h[130 - 128];
    let tech = upper_00h[147 - 128] >> 4;
    let separable = SFF8636_OPTICAL_CONNECTORS.contains(&connector);
    let optical = matches!(tech, 0..=7 | 9);
    let byte = upper_00h[142 - 128];
    (separable && optical && !matches!(byte, 0 | 1 | 255)).then(|| f64::from(byte) * 1000.0)
}

pub fn sff8636_cable_actual(upper_00h: &[u8], edition: Rev) -> Option<f64> {
    if !matches!(
        (edition.family, edition.major, edition.minor),
        (Family::Sff8636, 2, 11 | 12)
    ) {
        return None;
    }
    let connector = upper_00h[130 - 128];
    let tech = upper_00h[147 - 128] >> 4;
    let qualified = match connector {
        0x23 => matches!(tech, 0x0..=0x7 | 0x9..=0xf),
        0x21 => matches!(tech, 0xa..=0xf),
        _ => false,
    };
    let byte146 = upper_00h[146 - 128];
    (qualified && !matches!(byte146, 0 | 1 | 255)).then(|| f64::from(byte146))
}

/// CMIS 3.0 §1.7.3.10 Table 31, 4.0 §8.3.10 Table 8-19, and 5.0–5.4 §8.3.4.
/// Positive cable evidence is byte 85 codes 03h/04h and the low five bits of
/// byte 211 (1–26 through 5.2, 1–27 in 5.3/5.4). Whole-byte FFh is greater
/// than 6300 m. From 5.0 a zero base is undefined; 3.0/4.0 report it as 0 m.
pub fn cmis_cable_actual(lower: &[u8], upper_00h: &[u8], edition: Rev) -> Option<f64> {
    let max_lane = match (edition.family, edition.major, edition.minor) {
        (Family::Cmis, 3, 0) | (Family::Cmis, 4, 0) | (Family::Cmis, 5, 0..=2) => 26,
        (Family::Cmis, 5, 3..=4) => 27,
        _ => return None,
    };
    let media = lower[85];
    let lane = upper_00h[211 - 128] & 0x1f;
    if !matches!(media, 0x03 | 0x04) || !(1..=max_lane).contains(&lane) {
        return None;
    }
    let raw = upper_00h[202 - 128];
    if raw == 0xff {
        return None;
    }
    let base = raw & 0x3f;
    if edition.major >= 5 && base == 0 {
        return None;
    }
    let factor = match raw >> 6 {
        0 => 0.1,
        1 => 1.0,
        2 => 10.0,
        _ => 100.0,
    };
    Some(f64::from(base) * factor)
}

/// CMIS 3.0 Tables 22/45, 4.0 Tables 8-6/8-33, 5.0 and 5.1 Tables
/// 8-9/8-46, 5.2 Tables 8-10/8-47, 5.3 Tables 8-10/8-52, and 5.4
/// Tables 8-10/8-53. Only 5.4 Table 7-8 assigns these pseudo-NA codes.
pub fn cmis_module_readings(lower: &[u8], upper_01h: &[u8]) -> (Option<f64>, Option<f64>) {
    assert!(matches!(lower[1], 0x30 | 0x40 | 0x50..=0x54));
    if lower[2] & 0x80 != 0 {
        return (None, None);
    }
    let flags = upper_01h[159 - 128];
    let temp = i16::from_be_bytes([lower[14], lower[15]]);
    let vcc = u16::from_be_bytes([lower[16], lower[17]]);
    (
        (flags & 1 != 0 && (lower[1] != 0x54 || temp != i16::MIN)).then(|| f64::from(temp) / 256.0),
        (flags & 2 != 0 && (lower[1] != 0x54 || vcc != 0)).then(|| f64::from(vcc) / 10_000.0),
    )
}

/// OIF-CMIS-05.3 Tables 8-10, 8-49 and 8-52. A supported auxiliary
/// monitor reports absolute laser temperature only with observable bit 0.
pub fn cmis_53_laser_temperature(lower: &[u8], upper_01h: &[u8]) -> Option<f64> {
    if lower[1] != 0x53 || lower[2] & 0x80 != 0 {
        return None;
    }
    let observable = upper_01h[145 - 128];
    let support = upper_01h[159 - 128];
    let aux2 = support & 0x08 != 0 && observable & 0x02 == 0;
    let aux3 = support & 0x10 != 0 && observable & 0x04 == 0;
    let offset = match (aux2, aux3) {
        (true, false) => 20,
        (false, true) => 22,
        _ => return None,
    };
    Some(f64::from(i16::from_be_bytes([lower[offset], lower[offset + 1]])) / 256.0)
}

/// SFF-8636 Rev 2.11/2.12 Tables 6-8 and 6-24. The flat-memory bit
/// does not remove upper page 00h, so the same monitor flags apply.
pub fn qsfp_module_readings(lower: &[u8], upper_00h: &[u8]) -> (Option<f64>, Option<f64>) {
    assert!(matches!(lower[1], 0x09 | 0x0a));
    let flags = upper_00h[220 - 128];
    (
        (flags & 0x20 != 0).then(|| f64::from(i16::from_be_bytes([lower[22], lower[23]])) / 256.0),
        (flags & 0x10 != 0)
            .then(|| f64::from(u16::from_be_bytes([lower[26], lower[27]])) / 10_000.0),
    )
}

/// SFF-8636 Rev 2.11 and Rev 2.12 §6.2.5 and Tables 6-9/6-24.
/// Outer None means no qualified advertisement; inner None means 0 mW.
pub fn qsfp_tx_dbm(lower: &[u8], upper_00h: &[u8]) -> Option<[Option<f64>; 4]> {
    if !matches!(lower[1], 0x09 | 0x0a) || upper_00h[92] & 4 == 0 {
        return None;
    }
    Some([50, 52, 54, 56].map(|msb| {
        let count = u16::from_be_bytes([lower[msb], lower[msb + 1]]);
        (count != 0).then(|| 10.0 * (f64::from(count) / 10_000.0).log10())
    }))
}

/// SFF-8636 Rev 2.11 and Rev 2.12 §6.2.5 and §6.3.27, Tables 6-9 and 6-24.
/// Bit 220.3 set is average input power. Clear is unsupported or OMA, not
/// this concept. Outer None means no qualified advertisement; inner None is 0 mW.
pub fn qsfp_rx_dbm(lower: &[u8], upper_00h: &[u8]) -> Option<[Option<f64>; 4]> {
    if !matches!(lower[1], 0x09 | 0x0a) || upper_00h[92] & 0x08 == 0 {
        return None;
    }
    Some([34, 36, 38, 40].map(|msb| {
        let count = u16::from_be_bytes([lower[msb], lower[msb + 1]]);
        (count != 0).then(|| 10.0 * (f64::from(count) / 10_000.0).log10())
    }))
}

/// Health oracle: the table bases here are transcribed from the standards,
/// not the unified bindings, generated catalog, or unified goldens. Values
/// are physical units with optical power in linear mW until presentation.
pub struct HealthWitness {
    pub name: &'static str,
    pub thresholds: [f64; 4],
    pub samples: Vec<(Option<u16>, f64)>,
}

impl HealthWitness {
    pub fn expected(&self, sample: f64) -> Value {
        let [ha, la, hw, lw] = self.thresholds;
        let (severity, tripped) = if sample >= ha {
            ("alarm", Some("high_alarm"))
        } else if sample <= la {
            ("alarm", Some("low_alarm"))
        } else if sample >= hw {
            ("warning", Some("high_warning"))
        } else if sample <= lw {
            ("warning", Some("low_warning"))
        } else {
            ("ok", None)
        };
        let mut expected = serde_json::json!({});
        // Four zero thresholds are an unprogrammed set, not limits.
        if self.thresholds != [0.0; 4] {
            expected["verdict"] = serde_json::json!({"name": severity, "unified": severity});
            if let Some(bound) = tripped {
                expected["tripped_bound"] = serde_json::json!({"name": bound, "unified": bound});
            }
        }
        for (name, bound) in ["high_alarm", "low_alarm", "high_warning", "low_warning"]
            .into_iter()
            .zip(self.thresholds)
        {
            expected[name] = if !self.name.ends_with("_dbm_health") {
                serde_json::json!(bound)
            } else if bound == 0.0 {
                serde_json::json!({"no_power": true})
            } else {
                serde_json::json!({"dbm": 10.0 * bound.log10()})
            };
        }
        expected
    }
}

fn word(buf: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([buf[at], buf[at + 1]])
}

/// SFF-8472 Rev 12.3/12.4/12.5a §9.4 Table 9-5 and §§9.2–9.3.
pub fn sfp_health(a0: &[u8], a2: &[u8]) -> Vec<HealthWitness> {
    if !matches!(a0[94], 8..=10) || !matches!(a0[92] & 0x7c, 0x60 | 0x50) || a2.len() < 106 {
        return Vec::new();
    }
    let ext = a0[92] & 0x10 != 0;
    [
        ("temperature_c_health", 0, 96, 1.0 / 256.0, Some(84), None),
        (
            "supply_voltage_v_health",
            8,
            98,
            1.0 / 10_000.0,
            Some(88),
            None,
        ),
        ("tx_bias_ma_health", 16, 100, 1.0 / 500.0, Some(76), Some(1)),
        (
            "tx_power_dbm_health",
            24,
            102,
            1.0 / 10_000.0,
            Some(80),
            Some(1),
        ),
        (
            "rx_power_dbm_health",
            32,
            104,
            1.0 / 10_000.0,
            None,
            Some(1),
        ),
    ]
    .into_iter()
    .map(|(name, first, live, lsb, calibration, lane)| {
        let decode = |at| {
            let raw = word(a2, at);
            let mut count = if first == 0 {
                f64::from(raw as i16)
            } else {
                f64::from(raw)
            };
            if ext {
                count = if let Some(c) = calibration {
                    count * f64::from(word(a2, c)) / 256.0 + f64::from(word(a2, c + 2) as i16)
                } else {
                    (0..=4)
                        .map(|degree| {
                            let at = 72 - 4 * degree as usize;
                            f64::from(f32::from_be_bytes(a2[at..at + 4].try_into().unwrap()))
                                * count.powi(degree)
                        })
                        .sum()
                };
            }
            count * lsb
        };
        HealthWitness {
            name,
            thresholds: std::array::from_fn(|i| decode(first + 2 * i)),
            samples: vec![(lane, decode(live))],
        }
    })
    .collect()
}

/// SFF-8636 Rev 2.11 and 2.12 Tables 6-3, 6-8/9, 6-24 and 6-28.
pub fn qsfp_health(lower: &[u8], upper: &[u8], page3: &[u8]) -> Vec<HealthWitness> {
    if !matches!(lower[1], 9 | 10) || lower[2] & 4 != 0 || page3.len() < 72 {
        return Vec::new();
    }
    [
        ("temperature_c_health", 0x20, 0, 22, 1.0 / 256.0, 1),
        ("supply_voltage_v_health", 0x10, 16, 26, 1.0 / 10_000.0, 1),
        ("rx_power_dbm_health", 0x08, 48, 34, 1.0 / 10_000.0, 4),
        ("tx_power_dbm_health", 0x04, 64, 50, 1.0 / 10_000.0, 4),
    ]
    .into_iter()
    .filter(|&(_, flag, ..)| upper[92] & flag != 0)
    .map(|(name, _, first, live, lsb, count)| {
        let decode = |bytes, at| {
            let raw = word(bytes, at);
            if first == 0 {
                f64::from(raw as i16) * lsb
            } else {
                f64::from(raw) * lsb
            }
        };
        HealthWitness {
            name,
            thresholds: std::array::from_fn(|i| decode(page3, first + 2 * i)),
            samples: (0..count)
                .map(|i| {
                    (
                        (count > 1).then_some(i as u16 + 1),
                        decode(lower, live + 2 * i),
                    )
                })
                .collect(),
        }
    })
    .collect()
}

/// CMIS 5.3 Tables 8-10, 8-35, 8-49, 8-52, 8-62/63 and 8-89.
/// This oracle covers the OSFP/QSFP-DD single-bank fixture branch; the
/// separate acquisition tests exercise the refusal and 5.4 NA branches.
pub fn cmis_53_health(
    lower: &[u8],
    page0: &[u8],
    page1: &[u8],
    page2: &[u8],
    page11: &[u8],
) -> Vec<HealthWitness> {
    assert_eq!(lower[1], 0x53);
    if lower[2] & 0x80 != 0 || page2.len() < 72 {
        return Vec::new();
    }
    let flags = page1[31];
    let modes = page1[17];
    let (temp, vcc) = cmis_module_readings(lower, page1);
    let laser = cmis_53_laser_temperature(lower, page1);
    let mut results = Vec::new();
    for (name, bias, lsb, sample) in [
        ("temperature_c_health", 0, 1.0 / 256.0, temp),
        ("supply_voltage_v_health", 8, 1.0 / 10_000.0, vcc),
        (
            "laser_temperature_c_health",
            if flags & 8 != 0 && modes & 2 == 0 {
                24
            } else {
                32
            },
            1.0 / 256.0,
            laser,
        ),
    ] {
        if let Some(sample) = sample {
            results.push(HealthWitness {
                name,
                thresholds: std::array::from_fn(|i| {
                    let raw = word(page2, bias + 2 * i);
                    if bias == 8 {
                        f64::from(raw) * lsb
                    } else {
                        f64::from(raw as i16) * lsb
                    }
                }),
                samples: vec![(None, sample)],
            });
        }
    }
    if !matches!(lower[0], 0x18 | 0x19) || page1[14] & 3 != 0 {
        return results;
    }
    let lanes: Vec<_> = (0..8).filter(|i| page0[82] & (1 << i) == 0).collect();
    if lanes.is_empty() {
        return results;
    }
    let lane_flags = page1[32];
    let factor = (lane_flags >> 3) & 3;
    for (name, first, live, lsb, admitted) in [
        (
            "tx_power_dbm_health",
            48,
            26,
            1.0 / 10_000.0,
            lane_flags & 2 != 0,
        ),
        (
            "tx_bias_ma_health",
            56,
            42,
            f64::from(1 << factor) / 500.0,
            lane_flags & 1 != 0 && factor != 3,
        ),
        (
            "rx_power_dbm_health",
            64,
            58,
            1.0 / 10_000.0,
            lane_flags & 4 != 0 && page1[23] & 0x10 != 0,
        ),
    ] {
        if admitted {
            results.push(HealthWitness {
                name,
                thresholds: std::array::from_fn(|i| f64::from(word(page2, first + 2 * i)) * lsb),
                samples: lanes
                    .iter()
                    .map(|&i| {
                        (
                            Some(i as u16 + 1),
                            f64::from(word(page11, live + 2 * i)) * lsb,
                        )
                    })
                    .collect(),
            });
        }
    }
    results
}

// Status oracle, expressed in wire bytes rather than catalog fields or the
// unified tables. CMIS 3.0 Tables 18–19 and 65–66, CMIS 4.0 Tables 8-2/3
// and 8-57/58; CMIS 5.3 Tables 8-6/7 and 8-83/84.
pub fn cmis_module_state(revision: u8, byte: u8) -> Value {
    let code = (byte >> 1) & 7;
    let (name, unified) = match code {
        0 => ("reserved_0", None),
        1 => ("module_low_pwr", Some("low_power")),
        2 => ("module_pwr_up", Some("powering_up")),
        3 => ("module_ready", Some("ready")),
        4 => ("module_pwr_dn", Some("powering_down")),
        5 if revision < 0x50 => ("fault", Some("fault")),
        5 => ("module_fault", Some("fault")),
        _ => ("reserved_6_7", None),
    };
    json!({"name": name, "unified": unified})
}

pub fn cmis_data_path_state(bytes: &[u8]) -> Value {
    let states = [
        ("reserved_0", None),
        ("dp_deactivated", Some("deactivated")),
        ("dp_init", Some("initializing")),
        ("dp_deinit", Some("deinitializing")),
        ("dp_activated", Some("activated")),
        ("dp_tx_turn_on", Some("tx_turning_on")),
        ("dp_tx_turn_off", Some("tx_turning_off")),
        ("dp_initialized", Some("initialized")),
    ];
    json!((0..8)
        .map(|i| {
            let code = (bytes[128 + i / 2] >> (4 * (i % 2))) & 15;
            let (name, unified) = states
                .get(usize::from(code))
                .copied()
                .unwrap_or(("reserved_8_f", None));
            json!({"lane": i + 1, "value": {"name": name, "unified": unified}})
        })
        .collect::<Vec<_>>())
}

pub fn bit(byte: u8, index: usize) -> bool {
    byte & (1 << index) != 0
}

pub fn lane_bits(byte: u8, first: usize, count: usize) -> Value {
    json!((0..count)
        .map(|i| json!({"lane": i + 1, "value": bit(byte, first + i)}))
        .collect::<Vec<_>>())
}

const ALARM_WARNING_NAMES: [&str; 4] = ["high_alarm", "low_alarm", "high_warning", "low_warning"];

// CMIS lower flags (Table 8-9 in 5.3), Page 11h transmit and receive
// flags (Tables 8-87/88). `lanes` uses flat 128..255 offsets in this oracle.
pub fn cmis_flags(lower: &[u8], lanes: &[u8]) -> Facts {
    let mut expected = Facts::new();
    for (monitor, byte, first) in [
        ("temperature", 9, 0),
        ("supply_voltage", 9, 4),
        ("aux1", 10, 0),
        ("aux2", 10, 4),
        ("aux3", 11, 0),
        ("custom", 11, 4),
    ] {
        for (severity, bound) in ALARM_WARNING_NAMES.iter().enumerate() {
            expected.insert(
                format!("{monitor}_{bound}_flag"),
                json!(bit(lower[byte], first + severity)),
            );
        }
    }
    for (monitor, start) in [("tx_power", 139), ("tx_bias", 143), ("rx_power", 149)] {
        for (severity, bound) in ALARM_WARNING_NAMES.iter().enumerate() {
            expected.insert(
                format!("{monitor}_{bound}_flag"),
                lane_bits(lanes[start + severity], 0, 8),
            );
        }
    }
    for (flag, byte) in [
        ("latched_tx_fault", 135),
        ("latched_tx_los", 136),
        ("latched_tx_cdr_lol", 137),
        ("latched_rx_los", 147),
        ("latched_rx_cdr_lol", 148),
    ] {
        expected.insert(flag.into(), lane_bits(lanes[byte], 0, 8));
    }
    expected
}

// SFF-8636 2.11/2.12 Tables 6-5 to 6-7: module flags are MSB first;
// lane 1 and 3 occupy the upper nibble, lane 2 and 4 the lower nibble.
pub fn qsfp_flags(lower: &[u8]) -> Facts {
    let mut expected = Facts::new();
    for (monitor, byte) in [("temperature", 6), ("supply_voltage", 7)] {
        for (severity, bound) in ALARM_WARNING_NAMES.iter().enumerate() {
            expected.insert(
                format!("{monitor}_{bound}_flag"),
                json!(bit(lower[byte], 7 - severity)),
            );
        }
    }
    for (monitor, start) in [("rx_power", 9), ("tx_bias", 11), ("tx_power", 13)] {
        for (severity, bound) in ALARM_WARNING_NAMES.iter().enumerate() {
            let flags: Vec<_> = (0..4)
                .map(|i| {
                    let index = if i % 2 == 0 { 7 } else { 3 } - severity;
                    json!({"lane": i + 1, "value": bit(lower[start + i / 2], index)})
                })
                .collect();
            expected.insert(format!("{monitor}_{bound}_flag"), json!(flags));
        }
    }
    for (flag, byte, start) in [
        ("latched_rx_los", 3, 0),
        ("latched_tx_los", 3, 4),
        ("latched_tx_fault", 4, 0),
        ("latched_rx_cdr_lol", 5, 0),
        ("latched_tx_cdr_lol", 5, 4),
    ] {
        expected.insert(flag.into(), lane_bits(lower[byte], start, 4));
    }
    expected
}

/// Positive status evidence in a capture. Passive per-concept evidence is
/// checked even when a separate advertised flag makes the area refuse.
pub fn captured_status(fixture: &Fixture, edition: &str) -> (Facts, Facts, bool, bool) {
    let (mut status, mut latched) = (Facts::new(), Facts::new());
    let (mut cor, mut invalid_dp) = (false, false);
    match fixture.family {
        Family::Cmis => {
            let lower = fixture.read("lower");
            status.insert("module_state".into(), cmis_module_state(lower[1], lower[3]));
            if !bit(lower[2], 7) {
                status.insert("low_power".into(), json!(bit(lower[26], 4)));
                let ad = read_optional(&fixture.part("page-01h")).unwrap_or_default();
                let advertised =
                    |byte: usize, index| ad.get(byte - 128).is_some_and(|&v| bit(v, index));
                let page10 = read_optional(&fixture.part("page-10h"));
                if let Some(page) = page10.filter(|_| advertised(155, 1)) {
                    status.insert("tx_disabled".into(), lane_bits(page[2], 0, 8));
                }
                let page11 = read_optional(&fixture.part("page-11h"));
                let mut page11_flat = vec![0; 128];
                page11_flat.extend(page11.as_deref().unwrap_or(&[0; 128]));
                if page11.is_some() {
                    invalid_dp = lower[1] == 0x30
                        && page11_flat[128..132]
                            .iter()
                            .flat_map(|&v| [v & 15, v >> 4])
                            .any(|code| (5..=7).contains(&code));
                    if !invalid_dp {
                        status.insert("data_path_state".into(), cmis_data_path_state(&page11_flat));
                    }
                }
                latched = cmis_flags(&lower, &page11_flat);
                let module_flags = [
                    "temperature",
                    "supply_voltage",
                    "aux1",
                    "aux2",
                    "aux3",
                    "custom",
                ];
                for (index, monitor) in module_flags.into_iter().enumerate() {
                    if !advertised(159, index) {
                        latched.retain(|key, _| !key.starts_with(monitor));
                    }
                }
                for (index, monitor) in ["tx_bias", "tx_power", "rx_power"].into_iter().enumerate()
                {
                    if page11.is_none() || !advertised(160, index) {
                        latched.retain(|key, _| !key.starts_with(monitor));
                    }
                }
                for (name, byte, index) in [
                    ("latched_tx_fault", 157, 0),
                    ("latched_tx_los", 157, 1),
                    ("latched_tx_cdr_lol", 157, 2),
                    ("latched_rx_los", 158, 1),
                    ("latched_rx_cdr_lol", 158, 2),
                ] {
                    let has_flag = advertised(byte, index);
                    cor |= has_flag;
                    if !has_flag || page11.is_none() {
                        latched.remove(name);
                    }
                }
            }
        }
        Family::Sff8636
            if (edition == "2.11" && fixture.revision_byte() == 0x09)
                || (edition == "2.12" && fixture.revision_byte() == 0x0a) =>
        {
            let lower = fixture.read("lower");
            let upper = fixture.read("page-00h");
            let advertised = |byte: usize, index| bit(upper[byte - 128], index);
            cor = true; // Lower byte 3 has the Rx LOS latch; no startup-byte dependency.
            if bit(lower[93], 0) || lower[0] == 0x17 {
                status.insert("low_power".into(), json!(bit(lower[93], 1)));
            }
            if advertised(195, 4) {
                status.insert("tx_disabled".into(), lane_bits(lower[86], 0, 4));
            }
            latched = qsfp_flags(&lower);
            for (name, byte, index) in [
                ("temperature", 220, 5),
                ("supply_voltage", 220, 4),
                ("tx_power", 220, 2),
                ("latched_tx_fault", 195, 3),
                ("latched_tx_los", 195, 1),
                ("latched_rx_cdr_lol", 194, 4),
                ("latched_tx_cdr_lol", 194, 5),
            ] {
                if !advertised(byte, index) {
                    latched.retain(|key, _| !key.starts_with(name));
                }
            }
        }
        Family::Sff8472 if matches!(edition, "12.3" | "12.4" | "12.5") => {
            let a0 = fixture.read("a0h");
            if !bit(a0[92], 2) {
                if let Some(a2) = read_optional(&fixture.part("a2h")) {
                    for (name, ad, state) in
                        [("tx_disabled", 6, 7), ("tx_fault", 5, 2), ("rx_los", 4, 1)]
                    {
                        if bit(a0[93], ad) {
                            status.insert(name.into(), lane_bits(a2[110], state, 1));
                        }
                    }
                }
            }
        }
        _ => {}
    }
    (status, latched, cor, invalid_dp)
}

/// CMIS 5.4 synthetic VDM: the fixture-author's family golden names the
/// active instances. Thresholds come from the raw fixture, not unified JSON.
pub fn vdm_observables(fixture: &Fixture, golden: &Value) -> Value {
    let word = |sample: &Value| {
        u16::from_str_radix(sample.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
    };
    let decimal = |raw: u16, storage: &str| match storage {
        "u16" => f64::from(raw),
        "i16" => f64::from(i16::from_be_bytes(raw.to_be_bytes())),
        "f16" => f64::from(raw % 2048) * 10f64.powi(i32::from(raw / 2048) - 24),
        _ => panic!("unexpected synthetic VDM storage {storage}"),
    };
    Value::Array(
        golden["vdm"]["observables"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let set = row["global_threshold_set_id"].as_u64().unwrap() - 1;
                // CMIS 5.4 §8.27.5, Table 8-182: four 16-set pages,
                // each threshold set is four big-endian X16 words.
                let page = fixture.read(&format!("page-{:02x}h", 0x28 + set / 16));
                let base = (set % 16) as usize * 8;
                let storage = row["sample"]["storage"].as_str().unwrap();
                let bound = |index| decimal(self::word(&page, base + index), storage);
                json!({
                    "instance": row["instance"],
                    "observable_type": row["observable_type"],
                    "monitored_resource": row["monitored_resource"],
                    "threshold_set": set + 1,
                    "sample_raw": word(&row["sample_raw"]),
                    "sample_encoding": storage,
                    "sample": row["sample"]["value"],
                    "high_alarm": bound(0), "low_alarm": bound(2),
                    "high_warning": bound(4), "low_warning": bound(6),
                })
            })
            .collect(),
    )
}

/// Independent CMIS 5.4 Page 0Dh witness, §8.12 Tables 8-74–76.
/// Page and descriptor slices begin at wire byte 128.
pub fn firmware_registers(lower: &[u8], advertising: &[u8], management: Option<&[u8]>) -> Value {
    let version = |major, minor| json!({"major": major, "minor": minor});
    // §§8.2.9 and 8.4.1 reserve the all-zero and all-FF pairs.
    let mut result = json!({});
    if !matches!(&lower[39..41], [0, 0] | [255, 255]) {
        result["running_firmware"] = version(lower[39], lower[40]);
    }
    if lower[2] & 0x80 == 0 {
        if !matches!(&advertising[..2], [0, 0] | [255, 255]) {
            result["inactive_firmware"] = version(advertising[0], advertising[1]);
        }
        if let Some(page) = management.filter(|_| advertising[45] & 0x40 != 0) {
            let supported = |bit| page[0] & (1u8 << bit) != 0u8;
            result["firmware_management"] = json!({
                "cdb_download_supported": supported(7), "bank_a_supported": supported(0),
                "bank_b_supported": supported(1), "fixed_bank_supported": supported(2),
            });
            if supported(2) {
                result["firmware_management"]["fixed_load_provides_service"] = json!(supported(3));
            }
            for (key, index, bit) in [
                ("firmware_image_a", 20, 0),
                ("firmware_image_b", 56, 1),
                ("firmware_fixed_image", 92, 2),
            ] {
                if supported(bit) {
                    result[key] = version(page[index], page[index + 1]);
                    result[key]["build"] = json!(word(page, index + 2));
                }
            }
        }
    }
    result
}
