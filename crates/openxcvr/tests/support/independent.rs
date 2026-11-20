//! Fixture identity oracles. No unified bindings, plans, or results here.
use openxcvr::{
    core::{rev::Family, transport::BufTransport},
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

fn read_optional(path: &Path) -> Option<Vec<u8>> {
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
    fn part(&self, label: &str) -> PathBuf {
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
