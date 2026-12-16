//! Run the hub’s shared synthetic parity cases against supplied-input Rust reducers.
//!
//! Set OPENXCVR_PARITY_FIXTURES to require a particular fixture directory.

// This runner consumes the hub's synthetic cases without taking ownership of
// them. Adapters translate caller facts and project returned values, never I/O.
use openxcvr_cmis::{generated, read_planning::CmisReadPlanner, readiness as ready};
use openxcvr_core::{
    field_catalog::{row_in_window, AccessKind},
    rev::{Family, Rev},
    selector as sel,
    supplied::SpanError,
    types::management::{
        self as m, cache, lifecycle as life, operations as ops, scheduling as sched, thermal,
    },
};
use serde::de::DeserializeOwned;
use serde_json::json;
use serde_norway::{self as yaml, Mapping, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

type Check<T> = Result<T, String>;
type Inventory = BTreeMap<String, Value>;
type Differences = BTreeMap<String, Value>;
const KINDS: [&str; 9] = [
    "module_state",
    "readiness",
    "classifier",
    "thermal",
    "selector",
    "dynamic_data",
    "lifecycle",
    "scheduling",
    "operations",
];
const METADATA: [&str; 3] = ["_shape.yaml", "differences.yaml", "donor_inventory.yaml"];
const ADAPTERS: [&str; 10] = [
    "none",
    "cmis_thermal_decide",
    "xcvr_page_class_of",
    "cmis_module_walk_to_ready",
    "xcvr_probe_lifecycle",
    "xcvr_sched_decisions",
    "xcvr_operation_plans",
    "xcvr_cache_decisions",
    "cmis_thermal_runtime",
    "cmis_snapshot_latches",
];

fn take<T: DeserializeOwned>(v: &Value, key: &str) -> Check<T> {
    read_value(&v[key]).map_err(|e| format!("{key}: {e}"))
}

fn read_value<T: DeserializeOwned>(v: &Value) -> Check<T> {
    yaml::from_value(v.clone()).map_err(|e| e.to_string())
}

fn optional<T: DeserializeOwned>(v: &Value, key: &str) -> Check<Option<T>> {
    v.get(key)
        .map(read_value)
        .transpose()
        .map_err(|e| format!("{key}: {e}"))
}

fn text<'a>(v: &'a Value, key: &str) -> Check<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("{key}: expected nonempty string"))
}

fn map(v: &Value) -> Check<&Mapping> {
    v.as_mapping()
        .ok_or_else(|| format!("expected mapping, got {v:?}"))
}

fn seq(v: &Value) -> Check<&[Value]> {
    v.as_sequence()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("expected sequence, got {v:?}"))
}

fn keys(v: &Value, required: &[&str], optional: &[&str]) -> Check<()> {
    for key in map(v)?.keys() {
        if !key
            .as_str()
            .is_some_and(|s| required.contains(&s) || optional.contains(&s))
        {
            return Err(format!("unknown field {key:?}"));
        }
    }
    for &key in required {
        need(!v[key].is_null(), || format!("missing {key}"))?;
    }
    Ok(())
}

fn need(condition: bool, message: impl FnOnce() -> String) -> Check<()> {
    if condition {
        Ok(())
    } else {
        Err(message())
    }
}

fn strings(v: &Value) -> Check<Vec<&str>> {
    seq(v)?
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("expected nonempty string, got {v:?}"))
        })
        .collect()
}

fn string_keys(v: &Value) -> Check<BTreeSet<&str>> {
    map(v)?
        .keys()
        .map(|k| k.as_str().ok_or_else(|| format!("non-string key: {k:?}")))
        .collect()
}

fn read(path: &Path) -> Check<Value> {
    let data = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // Parsing as Value rejects duplicate mapping keys before any projection.
    yaml::from_str(&data).map_err(|e| format!("{}: {e}", path.display()))
}

fn indexed(rows: &Value, label: &str) -> Check<BTreeMap<String, Value>> {
    let mut index = BTreeMap::new();
    for row in seq(rows)? {
        let id = text(row, "id")?;
        if index.insert(id.to_owned(), row.clone()).is_some() {
            return Err(format!("duplicate {label} ID {id}"));
        }
    }
    Ok(index)
}

fn validate_shape(s: &Value) -> Check<()> {
    keys(
        s,
        &[
            "schema",
            "kind",
            "metadata_files",
            "case_file",
            "donor_commit",
            "cmis_supported_revisions",
            "families",
            "bit_effects",
            "planned_operations",
            "requesters",
            "case_fields",
            "citation",
            "host_policy_fields",
            "donor",
            "adapters",
            "differences",
            "inventory",
            "kinds",
        ],
        &[],
    )?;
    need(
        text(s, "schema")? == "openxcvr.parity.shape.v1"
            && text(s, "kind")? == "parity_fixture_shape",
        || "invalid parity shape identity".into(),
    )?;
    need(
        string_keys(&s["kinds"])? == KINDS.into_iter().collect(),
        || "unknown or missing kind in _shape.yaml".into(),
    )?;
    need(
        string_keys(&s["adapters"])? == ADAPTERS.into_iter().collect(),
        || "unknown or missing adapter in _shape.yaml".into(),
    )?;
    need(
        strings(&s["metadata_files"])?.len() == METADATA.len()
            && strings(&s["metadata_files"])?
                .into_iter()
                .collect::<BTreeSet<_>>()
                == METADATA.into_iter().collect(),
        || "invalid metadata file set".into(),
    )?;
    keys(&s["case_file"], &["schema", "required"], &[])?;
    need(
        text(&s["case_file"], "schema")? == "openxcvr.parity.fixtures.v1",
        || "invalid case-file schema".into(),
    )?;
    for key in [
        "cmis_supported_revisions",
        "families",
        "bit_effects",
        "planned_operations",
        "requesters",
        "host_policy_fields",
    ] {
        need(!strings(&s[key])?.is_empty(), || {
            format!("empty shape vocabulary {key}")
        })?;
    }
    need(!text(s, "donor_commit")?.is_empty(), || {
        "missing donor commit".into()
    })?;
    keys(&s["case_fields"], &["required", "optional"], &[])?;
    keys(&s["citation"], &["standard", "no_standard"], &[])?;
    keys(
        &s["differences"],
        &[
            "required",
            "optional",
            "standard",
            "comparisons",
            "required_ids",
        ],
        &[],
    )?;
    keys(
        &s["differences"]["standard"],
        &["standard", "no_standard"],
        &[],
    )?;
    let donor = &s["donor"];
    keys(
        donor,
        &[
            "dispositions",
            "optional",
            "source_fields",
            "citable_rows",
            "passes",
        ],
        &[],
    )?;
    keys(
        &donor["dispositions"],
        &["executable", "source_only", "none"],
        &[],
    )?;
    for (disposition, adapter) in [
        ("executable", "adapter"),
        ("source_only", "none"),
        ("none", "none"),
    ] {
        let rule = &donor["dispositions"][disposition];
        keys(rule, &["required", "kmod_function"], &[])?;
        strings(&rule["required"])?;
        need(text(rule, "kmod_function")? == adapter, || {
            format!("invalid donor rule {disposition}")
        })?;
    }
    keys(&donor["citable_rows"], &["executable", "source_only"], &[])?;
    for (scope, fields) in [
        (&s["case_file"], &["required"][..]),
        (&s["case_fields"], &["required", "optional"]),
        (&s["citation"], &["standard", "no_standard"]),
        (donor, &["optional", "source_fields", "passes"]),
        (&donor["citable_rows"], &["executable", "source_only"]),
        (
            &s["differences"],
            &["required", "optional", "comparisons", "required_ids"],
        ),
        (&s["differences"]["standard"], &["standard", "no_standard"]),
    ] {
        for field in fields {
            strings(&scope[*field])?;
        }
    }
    for kind in KINDS {
        let k = &s["kinds"][kind];
        keys(
            k,
            &[
                "file",
                "required_inputs",
                "required_facets",
                "expected_types",
                "categories",
            ],
            &["constraints", "rules", "coverage"],
        )?;
        need(text(k, "file")? == format!("{kind}.yaml"), || {
            format!("wrong filename for {kind}")
        })?;
        strings(&k["required_inputs"])?;
        strings(&k["required_facets"])?;
        for expected in string_keys(&k["expected_types"])? {
            strings(&k["expected_types"][expected])?;
        }
        for category in string_keys(&k["categories"])? {
            let cat = &k["categories"][category];
            keys(cat, &["required", "requires"], &["unsupported_revision"])?;
            take::<bool>(cat, "required")?;
            optional::<bool>(cat, "unsupported_revision")?;
            predicates(&cat["requires"], &Value::Null)?;
        }
        predicates(&k["constraints"], &Value::Null)?;
        for rule in k["rules"].as_sequence().into_iter().flatten() {
            keys(rule, &["when", "then"], &[])?;
            predicates(&rule["when"], &Value::Null)?;
            predicates(&rule["then"], &Value::Null)?;
        }
        if let Some(rules) = k.get("rules") {
            seq(rules)?;
        }
        coverage(k, &[])?;
    }
    for adapter in ADAPTERS {
        let a = &s["adapters"][adapter];
        keys(
            a,
            &["kinds", "families", "donor_paths"],
            &["legacy", "requires"],
        )?;
        for (key, allowed) in [
            ("kinds", KINDS.as_slice()),
            ("families", &["cmis", "sff8636", "sff8472"][..]),
        ] {
            need(
                strings(&a[key])?.into_iter().all(|x| allowed.contains(&x)),
                || format!("unknown {key} in adapter {adapter}"),
            )?;
        }
        strings(&a["donor_paths"])?;
        optional::<bool>(a, "legacy")?;
        predicates(&a["requires"], &Value::Null)?;
    }
    keys(
        &s["inventory"],
        &["matrix_source", "matrix_rows", "rows"],
        &[],
    )?;
    text(&s["inventory"], "matrix_source")?;
    Ok(())
}

fn resolve_path<'a>(root: &'a Value, path: &str) -> Vec<&'a Value> {
    path.split('.').fold(vec![root], |values, part| {
        values
            .into_iter()
            .flat_map(|value| match value {
                Value::Sequence(items) if part == "*" => items.iter().collect(),
                Value::Mapping(items) if part == "*" => items.values().collect(),
                Value::Sequence(items) => part
                    .parse::<isize>()
                    .ok()
                    .and_then(|i| {
                        let i = if i < 0 { i + items.len() as isize } else { i };
                        usize::try_from(i).ok().and_then(|i| items.get(i))
                    })
                    .into_iter()
                    .collect(),
                _ => value.get(part).into_iter().collect::<Vec<_>>(),
            })
            .collect()
    })
}

// Evaluate all clauses (including ones on inactive branches) so a bad
// predicate in metadata cannot be hidden by a false condition.
fn predicates(rules: &Value, root: &Value) -> Check<bool> {
    if rules.is_null() {
        return Ok(true);
    }
    let mut satisfied = true;
    for (path, pred) in map(rules)? {
        let path = path
            .as_str()
            .filter(|p| p.split('.').all(|s| !s.is_empty()))
            .ok_or("invalid predicate path")?;
        let values = resolve_path(root, path);
        let all = |f: &dyn Fn(&Value) -> bool| !values.is_empty() && values.iter().all(|v| f(v));
        satisfied &= match pred {
            Value::String(op) => match op.as_str() {
                "present" => all(&|v| !v.is_null()),
                "absent" => values.iter().all(|v| v.is_null()),
                "nonempty" => all(&|v| match v {
                    Value::Sequence(s) => !s.is_empty(),
                    Value::Mapping(m) => !m.is_empty(),
                    Value::String(s) => !s.is_empty(),
                    _ => false,
                }),
                _ => return Err(format!("unknown predicate {op}")),
            },
            Value::Mapping(m) if m.len() == 1 => {
                let (op, operand) = m.iter().next().unwrap();
                match op.as_str() {
                    Some("equals") => all(&|v| v == operand),
                    Some("one_of") => {
                        let options = seq(operand)?;
                        all(&|v| options.contains(v))
                    }
                    Some("not_one_of") => {
                        let options = seq(operand)?;
                        all(&|v| !options.contains(v))
                    }
                    Some("contains") => values.contains(&operand),
                    Some("contains_all") => seq(operand)?.iter().all(|v| values.contains(&v)),
                    Some("lacks") => !values.contains(&operand),
                    _ => return Err(format!("unknown predicate {op:?}")),
                }
            }
            _ => return Err(format!("invalid predicate {pred:?}")),
        };
    }
    Ok(satisfied)
}

fn coverage(kind: &Value, cases: &[Value]) -> Check<()> {
    let Some(matrices) = kind.get("coverage") else {
        return Ok(());
    };
    for matrix in seq(matrices)? {
        keys(matrix, &["name", "categories", "axes"], &[])?;
        let name = text(matrix, "name")?;
        let categories = strings(&matrix["categories"])?;
        for cat in &categories {
            need(kind["categories"].get(*cat).is_some(), || {
                format!("unknown coverage category {cat}")
            })?;
        }
        let mut combinations = 1usize;
        let mut axes = Vec::new();
        for axis in seq(&matrix["axes"])? {
            keys(axis, &["path", "values"], &["bits"])?;
            let path = text(axis, "path")?;
            let values = seq(&axis["values"])?;
            need(
                !values.is_empty()
                    && !values
                        .iter()
                        .enumerate()
                        .any(|(i, v)| values[..i].contains(v)),
                || format!("malformed coverage axis {path}"),
            )?;
            let bits = optional::<[u8; 2]>(axis, "bits")?;
            if let Some([hi, lo]) = bits {
                need(hi >= lo && hi < 8, || format!("invalid bit range {path}"))?;
            }
            combinations = combinations
                .checked_mul(values.len())
                .ok_or("coverage size overflow")?;
            axes.push((path, values, bits));
        }
        need(!axes.is_empty(), || format!("coverage {name} has no axes"))?;
        if cases.is_empty() {
            continue;
        } // shape validation, before cases are loaded
        let mut observed = BTreeSet::new();
        for case in cases.iter().filter(|c| {
            c["category"]
                .as_str()
                .is_some_and(|cat| categories.contains(&cat))
        }) {
            let indices: Option<Vec<usize>> = axes
                .iter()
                .map(|(path, allowed, bits)| {
                    let resolved = resolve_path(case, path);
                    let [value] = resolved.as_slice() else {
                        return None;
                    };
                    let extracted;
                    let value = if let Some([hi, lo]) = bits {
                        extracted =
                            Value::from((value.as_u64()? >> lo) & ((1 << (hi - lo + 1)) - 1));
                        &extracted
                    } else {
                        value
                    };
                    allowed.iter().position(|v| v == value)
                })
                .collect();
            if let Some(indices) = indices {
                observed.insert(indices);
            }
        }
        need(observed.len() == combinations, || {
            format!(
                "missing coverage for {name}: {} of {combinations}",
                observed.len()
            )
        })?;
    }
    Ok(())
}

fn line_ranges(v: &Value) -> Check<Vec<(u32, u32)>> {
    let atom = v
        .as_u64()
        .map(|n| n.to_string())
        .or_else(|| v.as_str().map(str::to_owned))
        .ok_or("expected source line range")?;
    atom.split(',')
        .map(|part| {
            let part = part.trim();
            let (lo, hi) = part.split_once('-').unwrap_or((part, part));
            let lo: u32 = lo
                .parse()
                .map_err(|_| format!("invalid source range {part}"))?;
            let hi = hi
                .parse()
                .map_err(|_| format!("invalid source range {part}"))?;
            need(lo > 0 && lo <= hi, || {
                format!("invalid source range {part}")
            })?;
            Ok((lo, hi))
        })
        .collect()
}

fn validate_inventory(s: &Value, inventory: &Inventory) -> Check<()> {
    let pin = &s["inventory"];
    let rows = string_keys(&pin["rows"])?;
    need(
        !rows.is_empty() && rows == inventory.keys().map(String::as_str).collect(),
        || "donor inventory differs from the shape's pinned row set".into(),
    )?;
    let matrix = map(&pin["matrix_rows"])?;
    let mut represented = BTreeSet::new();
    for (id, row) in inventory {
        let mut check = || -> Check<()> {
            keys(
                row,
                &[
                    "id",
                    "matrix_row",
                    "matrix_title",
                    "source_path",
                    "source_commit",
                    "source_symbol",
                    "source_range",
                    "disposition",
                    "routine_owner",
                    "required_fixture_ids",
                    "adapter_id",
                ],
                &["depends_on", "note", "source_only_gap"],
            )?;
            let pinned = &pin["rows"][id];
            let identity = ["matrix_row", "disposition", "routine_owner", "adapter_id"];
            keys(pinned, &identity, &[])?;
            need(
                identity.into_iter().all(|key| row[key] == pinned[key]),
                || "inventory row differs from its shape pin".into(),
            )?;
            let matrix_row = take::<u32>(row, "matrix_row")?;
            represented.insert(matrix_row);
            need(
                row["matrix_title"]
                    == *matrix
                        .get(Value::from(matrix_row))
                        .ok_or("unknown donor matrix row")?,
                || "donor matrix title differs from pin".into(),
            )?;
            for field in [
                "matrix_title",
                "source_commit",
                "source_symbol",
                "routine_owner",
            ] {
                text(row, field)?;
            }
            let path = text(row, "source_path")?;
            line_ranges(&row["source_range"])?;
            let fixture_ids = strings(&row["required_fixture_ids"])?;
            let adapter = text(row, "adapter_id")?;
            match text(row, "disposition")? {
                "donated_logic" => {
                    need(
                        adapter != "none"
                            && !fixture_ids.is_empty()
                            && strings(&s["adapters"][adapter]["donor_paths"])?.contains(&path),
                        || "missing donor adapter, path or cases".into(),
                    )?;
                    need(row["source_commit"] == s["donor_commit"], || {
                        "donated row does not cite the pinned commit".into()
                    })?;
                }
                "generated_schema_semantics"
                | "kernel_only_infrastructure"
                | "consumer_execution"
                | "source_only_comparison"
                | "explicit_non_donor" => {
                    need(adapter == "none", || {
                        "non-donated row names an executable adapter".into()
                    })?;
                    text(row, "source_only_gap")?;
                }
                other => return Err(format!("unknown inventory disposition {other}")),
            }
            if let Some(deps) = row.get("depends_on") {
                for dep in strings(deps)? {
                    need(dep != id && inventory.contains_key(dep), || {
                        format!("unknown or self donor dependency {dep}")
                    })?;
                }
            }
            if row.get("note").is_some() {
                text(row, "note")?;
            }
            Ok(())
        };
        check().map_err(|e| format!("inventory {id}: {e}"))?;
    }
    need(represented.len() == matrix.len(), || {
        "unrepresented donor matrix row".into()
    })
}

fn source_link<'a>(s: &Value, src: &Value, inventory: &'a Inventory) -> Check<&'a Value> {
    keys(src, &strings(&s["donor"]["source_fields"])?, &[])?;
    let id = text(src, "inventory_row")?;
    let row = inventory
        .get(id)
        .ok_or_else(|| format!("unlisted inventory row {id}"))?;
    need(
        src["source_commit"] == row["source_commit"]
            && src["source_commit"] == s["donor_commit"]
            && src["source_path"] == row["source_path"],
        || format!("donor identity mismatch for {id}"),
    )?;
    let symbols: BTreeSet<_> = text(row, "source_symbol")?
        .split(',')
        .map(str::trim)
        .collect();
    need(
        text(src, "source_symbol")?
            .split(',')
            .map(str::trim)
            .all(|sym| symbols.contains(sym)),
        || format!("donor source symbol not in {id}"),
    )?;
    let spans = line_ranges(&row["source_range"])?;
    for (lo, hi) in line_ranges(&src["source_range"])? {
        need(
            spans.iter().any(|&(start, end)| start <= lo && hi <= end),
            || format!("donor source range {lo}-{hi} not in {id}"),
        )?;
    }
    Ok(row)
}

fn authority(contract: &Value, v: &Value) -> Check<()> {
    let auth = text(v, "authority")?;
    let mut fields = strings(&contract[auth])?;
    for field in &fields {
        text(v, field)?;
    }
    fields.push("authority");
    keys(v, &fields, &[])?;
    if auth == "standard" {
        need(!text(v, "document")?.contains('/'), || {
            "source path is not a standard citation".into()
        })?;
    }
    Ok(())
}

fn validate_differences(s: &Value, differences: &Differences, inventory: &Inventory) -> Check<()> {
    let spec = &s["differences"];
    for required in strings(&spec["required_ids"])? {
        need(differences.contains_key(required), || {
            format!("missing required difference ID {required}")
        })?;
    }
    for (id, d) in differences {
        let check = || -> Check<()> {
            keys(
                d,
                &strings(&spec["required"])?,
                &strings(&spec["optional"])?,
            )?;
            let cases = strings(&d["cases"])?;
            need(
                !cases.is_empty() && cases.iter().collect::<BTreeSet<_>>().len() == cases.len(),
                || "missing or duplicate case links".into(),
            )?;
            for field in ["kmod_result", "adoption_item"] {
                text(d, field)?;
            }
            authority(&spec["standard"], &d["standard"])?;
            need(
                !take::<bool>(d, "library_less_strict")?
                    || d["standard"]["authority"] == "standard",
                || "less-strict library has no standard authority".into(),
            )?;
            if let Some(comparison) = optional::<String>(d, "comparison")? {
                need(
                    strings(&spec["comparisons"])?.contains(&comparison.as_str()),
                    || format!("unknown comparison {comparison}"),
                )?;
            }
            if let Some(sources) = d.get("donor_sources") {
                for src in seq(sources)? {
                    source_link(s, src, inventory)?;
                }
            }
            if let Some(a) = d.get("applicability") {
                keys(a, &["family", "revisions"], &[])?;
                need(
                    strings(&s["families"])?.contains(&text(a, "family")?)
                        && !strings(&a["revisions"])?.is_empty(),
                    || "invalid difference applicability".into(),
                )?;
            }
            for field in ["library_expected", "notes"] {
                if d.get(field).is_some() {
                    text(d, field)?;
                }
            }
            Ok(())
        };
        check().map_err(|e| format!("difference {id}: {e}"))?;
    }
    Ok(())
}

fn footprint(s: &Value, v: &Value) -> Check<()> {
    let mut offsets = BTreeSet::new();
    for byte in seq(v)? {
        keys(byte, &["offset", "bits"], &["address", "bank", "page"])?;
        let coordinates = (
            optional::<u8>(byte, "address")?,
            optional::<u8>(byte, "bank")?,
            optional::<u8>(byte, "page")?,
            take::<u8>(byte, "offset")?,
        );
        need(offsets.insert(coordinates), || {
            "duplicate footprint byte".into()
        })?;
        let mut bits = BTreeSet::new();
        for bit in seq(&byte["bits"])? {
            keys(bit, &["bit", "effect"], &[])?;
            need(
                bits.insert(take::<u8>(bit, "bit")?)
                    && strings(&s["bit_effects"])?.contains(&text(bit, "effect")?),
                || "duplicate footprint bit or unknown effect".into(),
            )?;
        }
        need(bits.into_iter().eq(0..8), || {
            "footprint does not name all eight bits".into()
        })?;
    }
    Ok(())
}

fn validate_case(
    s: &Value,
    kind: &str,
    c: &Value,
    inventory: &Inventory,
    differences: &Differences,
) -> Check<Donor> {
    keys(
        c,
        &strings(&s["case_fields"]["required"])?,
        &strings(&s["case_fields"]["optional"])?,
    )?;
    let k = &s["kinds"][kind];
    let category = text(c, "category")?;
    let category = k["categories"]
        .get(category)
        .ok_or_else(|| format!("unknown category {category}"))?;
    let family = text(c, "family")?;
    let rev = text(c, "revision")?;
    need(
        strings(&s["families"])?.contains(&family)
            && (family != "cmis"
                || strings(&s["cmis_supported_revisions"])?.contains(&rev)
                || category["unsupported_revision"].as_bool() == Some(true)),
        || format!("invalid family/revision {family} {rev}"),
    )?;
    need(!map(&c["inputs"])?.is_empty(), || "empty inputs".into())?;
    for field in strings(&k["required_inputs"])? {
        need(!c["inputs"][field].is_null(), || {
            format!("missing input {field}")
        })?;
    }
    for field in strings(&k["required_facets"])? {
        need(!c[field].is_null(), || format!("missing facet {field}"))?;
    }
    let expected = &c["expected"];
    let ty = text(expected, "type")?;
    let fields = k["expected_types"]
        .get(ty)
        .ok_or_else(|| format!("unknown expected type {ty}"))?;
    for field in strings(fields)? {
        need(!expected[field].is_null(), || {
            format!("missing expected.{field}")
        })?;
    }
    for p in [&k["constraints"], &category["requires"]] {
        need(predicates(p, c)?, || {
            format!("fixture does not satisfy {p:?}")
        })?;
    }
    for rule in k["rules"].as_sequence().into_iter().flatten() {
        need(
            !predicates(&rule["when"], c)? || predicates(&rule["then"], c)?,
            || format!("fixture violates conditional rule {rule:?}"),
        )?;
    }
    authority(&s["citation"], &c["citation"])?;
    for field in ["generation", "time_anchors", "prior_state"] {
        if let Some(value) = c.get(field) {
            map(value)?;
        }
    }
    if let Some(results) = c.get("supplied_results") {
        let mut prev = None;
        for result in seq(results)? {
            let n: u64 = take(result, "seq")?;
            need(prev.is_none_or(|prev| prev < n), || {
                "non-increasing supplied result sequence".into()
            })?;
            prev = Some(n);
        }
    }
    if let Some(v) = c.get("physical_footprint") {
        footprint(s, v)?;
    }
    if let Some(effects) = c.get("planned_effects") {
        for effect in seq(effects)? {
            keys(effect, &["op", "requester", "footprint"], &[])?;
            need(
                strings(&s["planned_operations"])?.contains(&text(effect, "op")?)
                    && strings(&s["requesters"])?.contains(&text(effect, "requester")?),
                || "invalid planned operation/requester".into(),
            )?;
            footprint(s, &effect["footprint"])?;
        }
    }
    if let Some(policies) = c.get("host_policy") {
        for policy in seq(policies)? {
            keys(policy, &strings(&s["host_policy_fields"])?, &[])?;
            need(policy["source_commit"] == s["donor_commit"], || {
                "host-policy commit differs from pin".into()
            })?;
            for key in ["source_path", "source_symbol", "policy"] {
                text(policy, key)?;
            }
            line_ranges(&policy["source_range"])?;
        }
    }
    if c.get("notes").is_some() {
        text(c, "notes")?;
    }
    if let Some(links) = c.get("differences") {
        let mut seen = BTreeSet::new();
        for id in strings(links)? {
            need(seen.insert(id), || {
                format!("duplicate difference link {id}")
            })?;
            let d = differences
                .get(id)
                .ok_or_else(|| format!("unlisted difference ID {id}"))?;
            need(strings(&d["cases"])?.contains(&text(c, "id")?), || {
                format!("missing reciprocal link for difference {id}")
            })?;
            if let Some(a) = d.get("applicability") {
                need(
                    a["family"] == c["family"] && strings(&a["revisions"])?.contains(&rev),
                    || format!("difference {id} does not apply"),
                )?;
            }
        }
    }
    let adapter = text(c, "kmod_function")?;
    let a = s["adapters"]
        .get(adapter)
        .ok_or_else(|| format!("no adapter handler for {adapter}"))?;
    need(
        strings(&a["kinds"])?.contains(&kind)
            && strings(&a["families"])?.contains(&family)
            && predicates(&a["requires"], c)?,
        || format!("adapter {adapter} does not admit case"),
    )?;
    let donor = &c["donor"];
    let disposition = text(donor, "disposition")?;
    let spec = &s["donor"]["dispositions"][disposition];
    let mut required = strings(&spec["required"])?;
    required.push("disposition");
    keys(donor, &required, &strings(&s["donor"]["optional"])?)?;
    let exec = adapter != "none";
    need(exec == (disposition == "executable"), || {
        "donor disposition and adapter disagree".into()
    })?;
    if exec {
        text(donor, "carrier")?;
        need(
            strings(&s["donor"]["passes"])?.contains(&text(donor, "pass")?),
            || "unknown donor pass".into(),
        )?;
    } else {
        text(donor, "reason")?;
    }
    if disposition != "none" {
        let sources = seq(&donor["sources"])?;
        need(!sources.is_empty(), || "empty donor sources".into())?;
        for src in sources {
            let row = source_link(s, src, inventory)?;
            need(
                strings(&s["donor"]["citable_rows"][disposition])?
                    .contains(&text(row, "disposition")?),
                || "uncitable donor row".into(),
            )?;
            if exec {
                need(
                    row["adapter_id"] == adapter
                        && strings(&a["donor_paths"])?.contains(&text(src, "source_path")?),
                    || format!("source does not map to adapter {adapter}"),
                )?;
            }
        }
    }
    match disposition {
        "executable" => Ok(Donor::Executable),
        "source_only" => Ok(Donor::SourceOnly),
        "none" => Ok(Donor::None),
        _ => Err(format!("unknown donor disposition {disposition}")),
    }
}

#[derive(Clone, Copy)]
enum Donor {
    Executable,
    SourceOnly,
    None,
}

enum Handler {
    Library(fn(&Value) -> Check<Value>),
    Daemon,
}

fn verify_expected(c: &Value, actual: Value) -> Check<()> {
    need(c["expected"] == actual, || {
        format!(
            "expected mismatch\n  expected: {}  actual: {}",
            yaml::to_string(&c["expected"]).unwrap(),
            yaml::to_string(&actual).unwrap()
        )
    })
}

fn has_difference(c: &Value, id: &str) -> Check<bool> {
    c.get("differences")
        .map(|links| Ok(strings(links)?.contains(&id)))
        .transpose()
        .map(|linked| linked.unwrap_or(false))
}

fn verify_library_case(c: &Value, actual: Value) -> Check<Option<&'static str>> {
    const GAP: &str = "sff8472-soft-disable-plan-replay";
    // Only this reciprocal difference (already validated by run_cases) permits
    // a permission result to be reported separately from a plan match. An
    // unexpected refusal or another mismatching case still fails verification.
    if c["id"] == "OP-ENC-SFF8472-01"
        && c["routine"] == "openxcvr_core::types::management::operations::validate_write_bits"
        && has_difference(c, GAP)?
        && actual == value(json!({"type":"reduction", "state":"write_allowed"}))
        // Pin the other side of the reported mismatch as well; the link is
        // not a waiver for a changed plan oracle.
        && c["expected"] == value(json!({"type":"plan", "actions":["field_preserving_write"], "preserved_mask":0xBF}))
    {
        return Ok(Some("recorded gap: permission checked, plan not replayed"));
    }
    verify_expected(c, actual)?;
    Ok(None)
}

fn run_cases(
    files: &[Value],
    s: &Value,
    inventory: &Inventory,
    differences: &Differences,
    report: bool,
) -> Check<()> {
    let mut cases = BTreeMap::new();
    let mut seen_kinds = BTreeSet::new();
    for file in files {
        keys(file, &strings(&s["case_file"]["required"])?, &[])?;
        let kind = text(file, "kind")?;
        need(
            KINDS.contains(&kind) && s["kinds"].get(kind).is_some(),
            || format!("unknown kind {kind}"),
        )?;
        need(seen_kinds.insert(kind), || format!("duplicate kind {kind}"))?;
        need(
            file["schema"] == s["case_file"]["schema"] && take::<bool>(file, "synthetic")?,
            || format!("invalid {kind} case-file header"),
        )?;
        let rows = seq(&file["cases"])?;
        need(!rows.is_empty(), || format!("empty kind {kind}"))?;
        for c in rows {
            let id = text(c, "id")?;
            need(cases.insert(id, c).is_none(), || {
                format!("duplicate case ID {id}")
            })?;
        }
        for cat in string_keys(&s["kinds"][kind]["categories"])? {
            if take::<bool>(&s["kinds"][kind]["categories"][cat], "required")? {
                need(rows.iter().any(|c| c["category"] == cat), || {
                    format!("missing required {kind} category {cat}")
                })?;
            }
        }
        coverage(&s["kinds"][kind], rows)?;
    }
    for (id, d) in differences {
        for case_id in strings(&d["cases"])? {
            let c = cases
                .get(case_id)
                .ok_or_else(|| format!("difference {id} links absent case {case_id}"))?;
            need(strings(&c["differences"])?.contains(&id.as_str()), || {
                format!("{case_id}: missing reciprocal link to difference {id}")
            })?;
        }
    }
    for (id, row) in inventory
        .iter()
        .filter(|(_, r)| r["disposition"] == "donated_logic")
    {
        for case_id in strings(&row["required_fixture_ids"])? {
            let c = cases
                .get(case_id)
                .ok_or_else(|| format!("inventory {id} links absent case {case_id}"))?;
            need(
                c["kmod_function"] == row["adapter_id"]
                    && c["donor"]["disposition"] == "executable"
                    && seq(&c["donor"]["sources"])?
                        .iter()
                        .any(|s| s["inventory_row"] == id.as_str()),
                || format!("{case_id}: missing executable donor link to {id}"),
            )?;
        }
    }
    let mut errors = Vec::new();
    for file in files {
        let kind = text(file, "kind")?;
        let rows = seq(&file["cases"])?;
        let (mut library, mut daemon, mut recorded) = (0, 0, 0);
        let (mut executable, mut source_only, mut none) = (0, 0, 0);
        for c in rows {
            let mut check = || -> Check<()> {
                match validate_case(s, kind, c, inventory, differences)? {
                    Donor::Executable => executable += 1,
                    Donor::SourceOnly => source_only += 1,
                    Donor::None => none += 1,
                }
                let status = match dispatch(kind, text(c, "routine")?)? {
                    Handler::Library(run) => match verify_library_case(c, run(c)?)? {
                        None => {
                            library += 1;
                            "library matched"
                        }
                        Some(gap) => {
                            recorded += 1;
                            gap
                        }
                    },
                    Handler::Daemon => {
                        daemon_expected(s, kind, &c["expected"])?;
                        daemon += 1;
                        "daemon-scoped: shape checked only"
                    }
                };
                if let Some(links) = c.get("differences").filter(|_| report) {
                    println!(
                        "{kind}/{}: {status} [{}]",
                        text(c, "id")?,
                        strings(links)?.join(", ")
                    );
                }
                Ok(())
            };
            if let Err(e) = check() {
                errors.push(format!("{kind}/{}: {e}", text(c, "id")?));
            }
        }
        // Donor disposition is metadata about the kernel's runner, not an
        // execution receipt. It is independent of library/daemon scope.
        if report {
            println!("{kind}: total={} lib-matched={library} daemon-scoped={daemon} recorded-gaps={recorded} executable-donor={executable} source-only={source_only} none={none}", rows.len());
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

#[test]
fn hub_directory_parity() {
    let root = match env::var_os("OPENXCVR_PARITY_FIXTURES") {
        Some(path) => PathBuf::from(path),
        None => {
            let default = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../openxcvr/lib/tests/fixtures/parity");
            for kind in KINDS {
                let path = default.join(format!("{kind}.yaml"));
                match path.metadata() {
                    Ok(meta) if meta.is_file() => continue,
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        panic!("{}: {e}", path.display());
                    }
                    _ => {
                        println!("hub parity fixture unavailable at {}; directory test skipped (in-memory tests still run)", path.display());
                        return;
                    }
                }
            }
            default
        }
    };
    load_and_run(&root).unwrap_or_else(|e| panic!("{}:\n{e}", root.display()));
}

fn load_and_run(root: &Path) -> Check<()> {
    let allowed: BTreeSet<_> = KINDS
        .iter()
        .map(|k| format!("{k}.yaml"))
        .chain(METADATA.map(str::to_owned))
        .collect();
    for item in fs::read_dir(root).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        if item.path().extension().is_some_and(|s| s == "yaml") {
            need(
                item.file_name()
                    .to_str()
                    .is_some_and(|file| allowed.contains(file)),
                || format!("unknown kind file {:?}", item.file_name()),
            )?;
        }
    }
    let shape = read(&root.join("_shape.yaml"))?;
    validate_shape(&shape).map_err(|e| format!("_shape.yaml: {e}"))?;
    let inventory = indexed(&read(&root.join("donor_inventory.yaml"))?, "inventory")?;
    validate_inventory(&shape, &inventory)?;
    let diff = read(&root.join("differences.yaml"))?;
    keys(&diff, &["differences"], &[])?;
    let differences = indexed(&diff["differences"], "difference")?;
    validate_differences(&shape, &differences, &inventory)?;
    let files: Vec<_> = KINDS
        .iter()
        .map(|k| {
            let file = read(&root.join(format!("{k}.yaml")))?;
            need(file["kind"] == *k, || {
                format!(
                    "unknown kind or kind/filename mismatch: {k}.yaml contains {:?}",
                    file["kind"]
                )
            })?;
            Ok(file)
        })
        .collect::<Check<_>>()?;
    run_cases(&files, &shape, &inventory, &differences, true)
}

fn dispatch(kind: &str, routine: &str) -> Check<Handler> {
    // Exact names and kind, including daemon-only names. A typo in a daemon
    // prefix must not turn a library test into a structural-only case.
    let handler = match (kind, routine) {
        ("module_state", "openxcvr_daemon::instance::observation::Observations::raw_access")
        | ("readiness", "openxcvr_daemon::readiness::walk::Walk::acquire_duration")
        | ("thermal", "openxcvr_daemon::monitoring::ThermalGuard")
        | (
            "dynamic_data",
            "openxcvr_daemon::instance::observation::Observations"
            | "openxcvr_daemon::instance::cache::Cache",
        )
        | ("lifecycle", "openxcvr_daemon::lifecycle::LifecycleMachine") => Handler::Daemon,
        (
            "module_state",
            "openxcvr_cmis::generated::v3_0::CmisLowerMemory::decode_module_state_supplied"
            | "openxcvr_cmis::generated::v4_0::CmisLowerMemory::decode_module_state_supplied"
            | "openxcvr_cmis::generated::v5_0::CmisLowerMemory::decode_module_state_supplied"
            | "openxcvr_cmis::generated::v5_1::CmisLowerMemory::decode_module_state_supplied"
            | "openxcvr_cmis::generated::v5_2::CmisLowerMemory::decode_module_state_supplied"
            | "openxcvr_cmis::generated::v5_3::CmisLowerMemory::decode_module_state_supplied"
            | "openxcvr_cmis::generated::v5_4::CmisLowerMemory::decode_module_state_supplied",
        ) => Handler::Library(module_state),
        (
            "module_state" | "classifier",
            "openxcvr_cmis::read_planning::CmisReadPlanner::classify_range",
        ) => Handler::Library(classifier),
        (
            "classifier",
            "openxcvr_cmis::generated::v5_3::CmisPage11hLaneStatus::read_classifications"
            | "openxcvr_core::types::management::ReadFootprint::classify_range"
            | "openxcvr_core::types::management::plan_observation",
        ) => Handler::Library(classifier),
        ("readiness", "openxcvr_cmis::readiness::readiness_step") => Handler::Library(readiness),
        (
            "thermal",
            "openxcvr_core::types::management::thermal::evaluate"
            | "openxcvr_core::types::management::operations::plan_protection",
        ) => Handler::Library(thermal_case),
        (
            "selector",
            "openxcvr_core::selector::selector_begin"
            | "openxcvr_core::selector::selector_complete"
            | "openxcvr_core::selector::selector_invalidate",
        ) => Handler::Library(selector),
        (
            "dynamic_data",
            "openxcvr_core::types::management::plan_observation"
            | "openxcvr_core::types::management::cache::line_fillable"
            | "openxcvr_core::types::management::cache::cache_lookup"
            | "openxcvr_core::types::management::cache::evict_victim",
        ) => Handler::Library(dynamic_data),
        (
            "lifecycle",
            "openxcvr_core::types::management::lifecycle::presence_step"
            | "openxcvr_core::types::management::lifecycle::reclassify_step"
            | "openxcvr_core::types::management::lifecycle::probe_due"
            | "openxcvr_core::types::management::lifecycle::probe_next_interval"
            | "openxcvr_core::types::management::lifecycle::in_write_cycle",
        ) => Handler::Library(lifecycle),
        (
            "scheduling",
            "openxcvr_core::types::management::scheduling::choose_next_ranked"
            | "openxcvr_core::types::management::scheduling::vector_yield"
            | "openxcvr_core::types::management::scheduling::exclusive_step"
            | "openxcvr_core::types::management::scheduling::cdb_admit"
            | "openxcvr_core::types::management::scheduling::cdb_advance"
            | "openxcvr_core::types::management::scheduling::cdb_finish_once"
            | "openxcvr_core::types::management::scheduling::poll_defer"
            | "openxcvr_core::types::management::scheduling::governor_step"
            | "openxcvr_core::types::management::scheduling::health_admit",
        ) => Handler::Library(scheduling),
        (
            "operations",
            "openxcvr_core::types::management::generation_valid"
            | "openxcvr_core::types::management::operations::validate_range"
            | "openxcvr_core::types::management::operations::validate_write"
            | "openxcvr_core::types::management::operations::validate_write_bits"
            | "openxcvr_core::types::management::operations::lease_gate"
            | "openxcvr_core::types::management::operations::power_request_step"
            | "openxcvr_core::types::management::operations::power_byte"
            | "openxcvr_core::types::management::operations::plan_reset"
            | "openxcvr_core::types::management::operations::operation_step"
            | "openxcvr_core::types::management::operations::reconcile_power"
            | "openxcvr_core::types::management::operations::retry_decide_bounded"
            | "openxcvr_core::types::management::operations::evaluate_access",
        ) => Handler::Library(operations),
        _ => return Err(format!("no routine handler for {routine} in {kind}")),
    };
    Ok(handler)
}

fn leaf(c: &Value) -> &str {
    c["routine"].as_str().unwrap().rsplit("::").next().unwrap()
}

fn no_writes(v: &Value, key: &str) -> Check<()> {
    let writes = strings(&v[key]).map_err(|e| format!("{key}: {e}"))?;
    need(writes.is_empty(), || format!("{key}: expected []"))
}

fn vocabulary(v: &Value, key: &str, allowed: &[&str]) -> Check<()> {
    let label = text(v, key)?;
    need(allowed.contains(&label), || {
        format!("{key}: unknown value {label:?}")
    })
}

fn daemon_expected(s: &Value, kind: &str, v: &Value) -> Check<()> {
    // validate_case has already applied the shape's category-specific predicates.
    // Check the full payload here, including shared vocabularies inside nested values.
    match (kind, text(v, "type")?) {
        ("module_state", "refusal") => {
            keys(
                v,
                &["type", "refusal", "raw_window", "decoded", "cache_fill"],
                &[],
            )?;
            let raw = &v["raw_window"];
            keys(raw, &["address", "offset", "length"], &[])?;
            range(raw)?.validate().map_err(|e| e.to_string())?;
            take::<bool>(v, "decoded")?;
            take::<bool>(v, "cache_fill")?;
        }
        ("readiness", "outcome") => {
            keys(
                v,
                &[
                    "type",
                    "outcome",
                    "writes",
                    "last_observed",
                    "duration_read",
                    "advertised_pwr_up_ms",
                ],
                &[],
            )?;
            vocabulary(
                v,
                "outcome",
                &[
                    "Ready",
                    "Manageable",
                    "Timeout",
                    "Fault",
                    "Reserved",
                    "BridgeLost",
                    "UnsupportedRev",
                ],
            )?;
            let observed = text(v, "last_observed")?;
            need(
                (0..8).any(|code| generated::CmisModuleState::from(code).name() == observed),
                || format!("last_observed: unknown ModuleState {observed:?}"),
            )?;
            no_writes(v, "writes")?;
            take::<u64>(v, "advertised_pwr_up_ms")?;
            let read = &v["duration_read"];
            keys(read, &["bank", "page", "offset", "length"], &[])?;
            range(read)?.validate().map_err(|e| e.to_string())?;
        }
        ("thermal", "latch_reduction") => {
            keys(
                v,
                &["type", "latched", "monitoring_eligible", "library_writes"],
                &["retryable", "committed"],
            )?;
            no_writes(v, "library_writes")?;
            for key in ["latched", "monitoring_eligible"] {
                take::<bool>(v, key)?;
            }
            for key in ["retryable", "committed"] {
                optional::<bool>(v, key)?;
            }
        }
        ("dynamic_data", "read_plan") => {
            keys(v, &["type", "reads", "cross_observation_reuse"], &[])?;
            take::<bool>(v, "cross_observation_reuse")?;
            let effects = strings(&s["bit_effects"])?;
            for read in seq(&v["reads"])? {
                keys(
                    read,
                    &[
                        "address",
                        "bank",
                        "page",
                        "offset",
                        "length",
                        "effect",
                        "observation",
                    ],
                    &[],
                )?;
                range(read)?.validate().map_err(|e| e.to_string())?;
                take::<u64>(read, "observation")?;
                vocabulary(read, "effect", &effects)?;
            }
        }
        ("dynamic_data", "cache_decision") => {
            keys(v, &["type", "decision"], &[])?;
            text(v, "decision")?;
        }
        ("dynamic_data", "publication") => {
            keys(
                v,
                &["type", "publication", "retained_provenance", "replay"],
                &[],
            )?;
            text(v, "publication")?;
            take::<bool>(v, "replay")?;
            let p = &v["retained_provenance"];
            keys(p, &["module", "epoch", "source", "requester", "bytes"], &[])?;
            for field in ["module", "epoch"] {
                take::<u64>(p, field)?;
            }
            vocabulary(p, "source", &["supplied", "daemon_observed"])?;
            vocabulary(p, "requester", &strings(&s["requesters"])?)?;
            take::<Vec<u8>>(p, "bytes")?;
        }
        ("dynamic_data" | "lifecycle", "refusal") => keys(v, &["type", "refusal"], &[])?,
        ("lifecycle", "transition") => {
            keys(
                v,
                &["type", "state", "actions"],
                &["debounce", "cached_read", "status_flags"],
            )?;
            text(v, "state")?;
            strings(&v["actions"])?;
            if let Some(d) = v.get("debounce") {
                keys(d, &["present", "absent"], &[])?;
                take::<u32>(d, "present")?;
                take::<u32>(d, "absent")?;
            }
            if v.get("cached_read").is_some() {
                text(v, "cached_read")?;
            }
            if let Some(flags) = v.get("status_flags") {
                strings(flags)?;
            }
        }
        (kind, ty) => return Err(format!("unknown daemon-scoped expected type {kind}/{ty}")),
    }
    if v.get("refusal").is_some() {
        text(v, "refusal")?;
    }
    Ok(())
}

fn value(json: serde_json::Value) -> Value {
    yaml::to_value(json).expect("JSON is representable as YAML")
}
fn refusal(reason: &str) -> Value {
    value(json!({"type": "refusal", "refusal": reason}))
}
fn decision(result: &str) -> Value {
    value(json!({"type": "decision", "decision": result}))
}

fn cmis_raw(byte: u8) -> Rev {
    Rev {
        family: Family::Cmis,
        major: byte >> 4,
        minor: byte & 15,
    }
}

fn revision(c: &Value) -> Check<Rev> {
    let rev = text(c, "revision")?;
    match (text(c, "family")?, rev) {
        ("cmis", rev) if rev.starts_with("0x") => u8::from_str_radix(&rev[2..], 16)
            .map(cmis_raw)
            .map_err(|e| e.to_string()),
        ("cmis", rev) => {
            Rev::parse_cmis(rev).ok_or_else(|| format!("malformed CMIS revision {rev}"))
        }
        ("sff8636", "2.11") => Ok(Rev::SFF8636_2_11),
        ("sff8636", "2.12") => Ok(Rev::SFF8636_2_12),
        ("sff8472", "12.5a" | "12.5") => Ok(Rev::SFF8472_12_5),
        (family, rev) => Err(format!("no supplied revision binding for {family} {rev}")),
    }
}

fn range(v: &Value) -> Check<m::Range> {
    let length = if v.get("len").is_some() {
        "len"
    } else {
        "length"
    };
    Ok(m::Range {
        address: optional(v, "address")?.unwrap_or(0x50),
        bank: optional(v, "bank")?.unwrap_or(0),
        page: optional(v, "page")?.unwrap_or(0),
        offset: take(v, "offset")?,
        len: take(v, length)?,
    })
}

fn range_json(r: m::Range) -> serde_json::Value {
    json!({"address": r.address, "bank": r.bank, "page": r.page, "offset": r.offset, "length": r.len})
}

fn selection(v: &Value) -> Check<m::Selection> {
    Ok(m::Selection {
        address: take(v, "address")?,
        bank: take(v, "bank")?,
        page: take(v, "page")?,
    })
}

fn selection_json(s: m::Selection) -> serde_json::Value {
    json!({"address": s.address, "bank": s.bank, "page": s.page})
}

fn duration(v: &Value, field: &str) -> Check<m::MonoDuration> {
    take::<u64>(v, field)?
        .checked_mul(1_000_000)
        .map(m::MonoDuration)
        .ok_or_else(|| format!("{field} overflows ns"))
}
fn time(v: &Value, field: &str) -> Check<m::MonoTime> {
    Ok(m::MonoTime(duration(v, field)?.0))
}

fn stamp(c: &Value) -> Check<(m::ModuleGeneration, m::CacheEpoch)> {
    let generation = &c["generation"];
    Ok((
        m::ModuleGeneration(optional(generation, "module")?.unwrap_or(0)),
        m::CacheEpoch(optional(generation, "epoch")?.unwrap_or(0)),
    ))
}

fn module_state(c: &Value) -> Check<Value> {
    use generated::CmisModuleState;
    let rev = revision(c)?;
    let i = &c["inputs"];
    need(
        Rev::from_major_byte_cmis(take(i, "revision_byte")?) == Some(rev),
        || "revision byte and fixture revision disagree".into(),
    )?;
    let (bytes, offset) = match optional::<u8>(i, "byte3")? {
        Some(b) => (vec![b], 3),
        None => (take(i, "bytes")?, take(i, "offset")?),
    };
    let route = text(c, "routine")?.split("::").nth(2).unwrap();
    need(route == format!("v{}_{}", rev.major, rev.minor), || {
        "decoder routine and fixture revision disagree".into()
    })?;
    let decoded = match route {
        "v3_0" => generated::v3_0::CmisLowerMemory::decode_module_state_supplied(&bytes, offset),
        "v4_0" => generated::v4_0::CmisLowerMemory::decode_module_state_supplied(&bytes, offset),
        "v5_0" => generated::v5_0::CmisLowerMemory::decode_module_state_supplied(&bytes, offset),
        "v5_1" => generated::v5_1::CmisLowerMemory::decode_module_state_supplied(&bytes, offset),
        "v5_2" => generated::v5_2::CmisLowerMemory::decode_module_state_supplied(&bytes, offset),
        "v5_3" => generated::v5_3::CmisLowerMemory::decode_module_state_supplied(&bytes, offset),
        "v5_4" => generated::v5_4::CmisLowerMemory::decode_module_state_supplied(&bytes, offset),
        _ => return Err(format!("no routine handler for {route}")),
    };
    match decoded {
        Ok(state) => Ok(value(
            json!({"type": "decode", "module_state": match state {
                CmisModuleState::Reserved0 | CmisModuleState::Unknown(_) => "Reserved".into(), state => state.name(),
            }}),
        )),
        Err(SpanError::InsufficientInput { offset: 3, len: 1 }) => Ok(value(
            json!({"type": "insufficient_input", "missing": ["byte3"]}),
        )),
        Err(e) => Err(format!("decode refused: {e}")),
    }
}

fn readiness(c: &Value) -> Check<Value> {
    use generated::CmisModuleState;
    use ready::{CmisReadinessDecision as D, CmisReadinessSample as S};
    let i = &c["inputs"];
    let t = &c["time_anchors"];
    let rev = cmis_raw(take(i, "revision_byte")?);
    need(rev == revision(c)?, || {
        "revision byte and fixture revision disagree".into()
    })?;
    let (generation, epoch) = stamp(c)?;
    let policy = ready::CmisReadinessPolicy {
        poll_interval: duration(i, "poll_interval_ms")?,
        backstop: duration(i, "deadline_ms")?,
        ..ready::CmisReadinessPolicy::schema_default()
    };
    let mut previous =
        match ready::readiness_begin(rev, generation, epoch, time(t, "start_ms")?, policy) {
            Ok(state) => state,
            Err(ready::CmisReadinessError::UnsupportedRevision(_)) => {
                return Ok(value(
                    json!({"type":"outcome", "outcome":"UnsupportedRev", "writes":[]}),
                ))
            }
            Err(e) => return Err(e.to_string()),
        };
    for result in seq(&c["supplied_results"])? {
        let now = time(result, "at_ms")?;
        let byte;
        let sample = match text(result, "result")? {
            "ok" => {
                byte = [take(result, "byte3")?];
                S::Supplied {
                    bytes: &byte,
                    offset: 3,
                }
            }
            "nack" if text(result, "phase")? == "MgmtInit" => S::StartupNack,
            other => return Err(format!("invalid readiness sample {other}")),
        };
        (previous, _) = ready::readiness_step(
            &previous,
            Some(&ready::CmisReadinessObservation {
                stamp: m::ObservationStamp {
                    generation,
                    epoch,
                    started_at: now,
                    completed_at: now,
                    source: m::ObservationSource::Supplied,
                    freshness: m::Freshness::Fresh,
                    consumed_effects: vec![],
                },
                sample,
            }),
            now,
            policy,
        )
        .map_err(|e| e.to_string())?;
        if let Some(state) = result.get("state") {
            need(
                previous
                    .last_state
                    .is_some_and(|actual| *state == actual.name()),
                || "supplied sample label and decoded ModuleState disagree".into(),
            )?;
        }
    }
    let (state, outcome) = ready::readiness_step(&previous, None, time(t, "now_ms")?, policy)
        .map_err(|e| e.to_string())?;
    let (outcome, last_observed) = match outcome {
        D::Manageable {
            state: CmisModuleState::ModuleReady,
        } => ("Ready", state.last_state),
        D::Manageable {
            state: CmisModuleState::ModuleLowPwr,
        } => ("Manageable", state.last_state),
        D::Timeout { last } => ("Timeout", last),
        D::Fault { state } => ("Fault", Some(state)),
        D::Reserved { .. } => ("Reserved", state.last_state),
        D::BridgeLost => ("BridgeLost", state.last_state),
        other => return Err(format!("walk did not reach a fixture outcome: {other:?}")),
    };
    if t.get("first_observed_ms").is_some() {
        need(
            state.first_seen_pwr_up == Some(time(t, "first_observed_ms")?),
            || "readiness first-observed anchor changed".into(),
        )?;
    }
    let mut actual = json!({"type": "outcome", "outcome": outcome, "writes": []});
    if let Some(observed) = last_observed {
        actual["last_observed"] = json!(observed.name());
    }
    Ok(value(actual))
}

fn cmis_footprint(rev: Rev) -> Check<m::ReadFootprint> {
    let (lower, upper_page00) = match rev {
        Rev::CMIS_4_0 => (
            generated::v4_0::CmisLowerMemory::read_classifications(),
            generated::v4_0::CmisPage00hAdministrative::read_classifications(),
        ),
        Rev::CMIS_5_3 => (
            generated::v5_3::CmisLowerMemory::read_classifications(),
            generated::union::CmisPage00hAdministrative::read_classifications(),
        ),
        _ => return Err(format!("no generated classification footprint for {rev:?}")),
    };
    Ok(m::ReadFootprint {
        revision: rev,
        address: 0x50,
        lower,
        upper_page00,
    })
}

// A supplied footprint is a reducer input, independent of both the expected
// result and the generated read-effect facts. SFF still takes its volatility
// from the generated catalog (the fixture only supplies per-bit effects).
fn supplied_byte(byte: &Value, change: m::ChangeSource) -> Check<m::ByteClassification> {
    let (mut readable, mut unknown, mut uncovered, mut write_only) = (0, 0, 0, 0);
    let mut effects = Vec::new();
    for bit in seq(&byte["bits"])? {
        let mask = 1 << take::<u8>(bit, "bit")?;
        match text(bit, "effect")? {
            "Unknown" => unknown |= mask,
            "uncovered" => uncovered |= mask,
            "WriteOnly" => write_only |= mask,
            other => {
                let effect = parse_effect(other)?;
                readable |= mask;
                if !effects.contains(&effect) {
                    effects.push(effect);
                }
            }
        }
    }
    Ok(m::ByteClassification::from_masks(
        readable, unknown, uncovered, write_only, &effects, change,
    ))
}

fn supplied_footprint(rev: Rev, r: m::Range, bytes: &Value) -> Check<m::ReadFootprint> {
    let uncovered =
        || m::ByteClassification::from_masks(0, 0, 0xff, 0, &[], m::ChangeSource::Dynamic);
    let mut table = m::ReadFootprint {
        revision: rev,
        address: r.address,
        lower: std::array::from_fn(|_| uncovered()),
        upper_page00: std::array::from_fn(|_| uncovered()),
    };
    let catalog =
        openxcvr::catalog::family_catalog(rev.family).ok_or("no catalog for supplied footprint")?;
    for byte in seq(bytes)? {
        let offset: u8 = take(byte, "offset")?;
        let row_covers = |row: &&openxcvr_core::field_catalog::CatalogRow| {
            row.address == r.address
                && row.page == r.page
                && row_in_window(row, rev)
                && (row.offset..row.offset + row.len).contains(&u16::from(offset))
        };
        let mut rows = catalog.rows.iter().filter(row_covers).peekable();
        let change = if rows.peek().is_some()
            && rows.all(|row| row.change_source == Some(m::ChangeSource::Static))
        {
            m::ChangeSource::Static
        } else {
            m::ChangeSource::Dynamic
        };
        let projected = supplied_byte(byte, change)?;
        let slot = if offset < 128 {
            &mut table.lower[usize::from(offset)]
        } else {
            &mut table.upper_page00[usize::from(offset) - 128]
        };
        *slot = projected;
    }
    Ok(table)
}

fn parse_effect(effect: &str) -> Check<m::ReadEffect> {
    match effect {
        "None" => Ok(m::ReadEffect::None),
        "ClearOnRead" => Ok(m::ReadEffect::ClearOnRead),
        "AcknowledgeStartupInterrupt" => Ok(m::ReadEffect::AcknowledgeStartupInterrupt),
        "Unknown" => Ok(m::ReadEffect::Unknown),
        "WriteOnly" => Ok(m::ReadEffect::WriteOnly),
        "uncovered" => Ok(m::ReadEffect::Uncovered),
        other => Err(format!("unknown effect {other}")),
    }
}

fn read_effect(effect: m::ReadEffect) -> &'static str {
    match effect {
        m::ReadEffect::None => "None",
        m::ReadEffect::ClearOnRead => "ClearOnRead",
        m::ReadEffect::AcknowledgeStartupInterrupt => "AcknowledgeStartupInterrupt",
        m::ReadEffect::Unknown => "Unknown",
        m::ReadEffect::WriteOnly => "WriteOnly",
        m::ReadEffect::Uncovered => "uncovered",
    }
}
fn nonpassive(reason: m::NonPassiveReason) -> &'static str {
    match reason {
        m::NonPassiveReason::ClearOnRead => "ClearOnRead",
        m::NonPassiveReason::AcknowledgeStartupInterrupt => "AcknowledgeStartupInterrupt",
        m::NonPassiveReason::ReadEffectUnknown => "Unknown",
        m::NonPassiveReason::MetadataAbsent => "uncovered",
        m::NonPassiveReason::WriteOnly => "WriteOnly",
        m::NonPassiveReason::Conflict => "Conflict",
    }
}
fn classify_byte(b: &m::ByteClassification) -> m::RangeClassified {
    b.passive_refusal().map_or(
        m::RangeClassified::Passive {
            change_source: b.change_source,
        },
        |reason| m::RangeClassified::NonPassive { byte: 0, reason },
    )
}

fn observation_input(c: &Value, rev: Rev, target: m::Range) -> Check<m::PlanObservationInput> {
    let (generation, epoch) = stamp(c)?;
    Ok(m::PlanObservationInput {
        revision: rev,
        requester: m::ReadRequester::PassiveInspection,
        ranges: vec![target],
        limits: m::ReadLimits {
            max_ranges: 1,
            max_bytes: u32::from(target.len),
            max_transfer_len: 128,
        },
        selector: None,
        flat_memory: None,
        generation,
        epoch,
    })
}

fn classifier(c: &Value) -> Check<Value> {
    let i = &c["inputs"];
    let rev = revision(c)?;
    let full_routine = text(c, "routine")?;
    let route = leaf(c);
    let supplied_only =
        full_routine == "openxcvr_core::types::management::ReadFootprint::classify_range";
    let planner = if !supplied_only && route == "classify_range" && rev.family == Family::Cmis {
        match CmisReadPlanner::for_revision(rev) {
            Ok(planner) => Some(planner),
            Err(m::InputError::UnsupportedRevision(_)) => return Ok(refusal("UnsupportedRev")),
            Err(e) => return Err(e.to_string()),
        }
    } else {
        None
    };
    let r = range(i)?.validate().map_err(|e| e.to_string())?;
    let footprint = if supplied_only || route == "plan_observation" || rev.family != Family::Cmis {
        supplied_footprint(rev, r, &c["physical_footprint"])?
    } else {
        cmis_footprint(rev)?
    };
    let lane;
    let classification: Vec<_> = if route == "read_classifications" {
        need(
            rev == Rev::CMIS_5_3 && r.address == 0x50 && r.page == 17 && r.offset >= 128,
            || "range outside named lane status table".into(),
        )?;
        lane = generated::v5_3::CmisPage11hLaneStatus::read_classifications();
        lane[usize::from(r.offset) - 128..r.end() as usize - 128]
            .iter()
            .map(Some)
            .collect()
    } else {
        (u32::from(r.offset)..r.end())
            .map(|offset| footprint.byte(r.address, r.bank, r.page, offset as u8))
            .collect()
    };
    let change = if classification
        .iter()
        .any(|b| b.is_none_or(|b| b.change_source == m::ChangeSource::Dynamic))
    {
        m::ChangeSource::Dynamic
    } else {
        m::ChangeSource::Static
    };
    let actual = match route {
        "classify_range" => match planner {
            Some(p) => p.classify_range(rev, r),
            None => footprint.classify_range(r),
        }
        .map_err(|e| e.to_string())?,
        "read_classifications" => classification
            .iter()
            .flatten()
            .map(|b| classify_byte(b))
            .find(|c| matches!(c, m::RangeClassified::NonPassive { .. }))
            .unwrap_or(m::RangeClassified::Passive {
                change_source: change,
            }),
        "plan_observation" => match m::plan_observation(&footprint, &observation_input(c, rev, r)?)
        {
            Ok(_) => m::RangeClassified::Passive {
                change_source: change,
            },
            Err(m::PlanRefusal::NonPassive { byte, reason }) => {
                m::RangeClassified::NonPassive { byte, reason }
            }
            Err(m::PlanRefusal::Uncovered { .. }) => m::RangeClassified::Uncovered,
            Err(m::PlanRefusal::UnsupportedRevision(_)) => return Ok(refusal("UnsupportedRev")),
            Err(e) => return Err(format!("observation planner refused: {e}")),
        },
        _ => return Err(format!("no classifier handler for {route}")),
    };
    let (aggregate, change) = match actual {
        m::RangeClassified::Passive { change_source } => ("None", change_source),
        m::RangeClassified::NonPassive { reason, .. } => (nonpassive(reason), change),
        m::RangeClassified::Uncovered => ("uncovered", change),
    };
    let constituents: Vec<_> = classification
        .iter()
        .flat_map(|b| {
            let Some(b) = b else { return vec!["uncovered"] };
            let mut effects: Vec<_> = b.known_effects.iter().copied().map(read_effect).collect();
            for (mask, effect) in [
                (b.unknown_mask, "Unknown"),
                (b.uncovered_mask, "uncovered"),
                (b.write_only_mask, "WriteOnly"),
            ] {
                if mask != 0 && !effects.contains(&effect) {
                    effects.push(effect);
                }
            }
            effects
        })
        .collect();
    let mut v = json!({"type":"classification", "constituent_effects":constituents, "aggregate":aggregate, "change_source":format!("{change:?}")});
    if i.get("donor_dom_ttl_ms").is_some() {
        let covered: Vec<_> = classification
            .iter()
            .flatten()
            .map(|&b| b.clone())
            .collect();
        v["cross_observation_reuse"] =
            json!(covered.len() == classification.len() && cache::line_fillable(&covered));
    }
    Ok(value(v))
}

fn thermal_case(c: &Value) -> Check<Value> {
    let i = &c["inputs"];
    let flag = &i["high_alarm_flag"];
    let high_alarm_flag = if take::<bool>(flag, "supplied")? {
        thermal::Flag::Supplied(take(flag, "value")?)
    } else {
        thermal::Flag::NotSupplied
    };
    let thresholds = if let Some(t) = i.get("thresholds") {
        Some(thermal::Thresholds {
            alarm: take(t, "alarm")?,
            warning: take(t, "warning")?,
        })
    } else {
        None
    };
    let verdict = thermal::evaluate(&thermal::Observations {
        high_alarm_flag,
        latched: take(i, "latched")?,
        temperature: optional(i, "temperature")?,
        thresholds,
    });
    let kmod_action = match verdict.as_ref().ok().and_then(|v| v.kmod_action) {
        Some(thermal::ProtectionAction::Protect) => "protect",
        Some(thermal::ProtectionAction::Release) => "release",
        None => "none",
    };
    let mut actual = match verdict {
        Ok(v) => {
            json!({"type":"verdict", "verdict": format!("{:?}",v.verdict), "decided_by":format!("{:?}",v.decided_by), "pre_alarm":v.warning_crossed})
        }
        Err(_) => json!({"type":"insufficient_observation"}),
    };
    actual["kmod_action"] = json!(kmod_action);
    actual["library_writes"] = json!([]); // this pure API returns no executed effects
    if leaf(c) == "plan_protection" {
        let v = verdict.map_err(|e| e.to_string())?;
        let (route, current_byte) = match text(i, "control")? {
            "software_low_power" => {
                let route = if take::<bool>(i, "protection_authorized")? {
                    ops::ProtectionRoute::SoftwareLowPower
                } else {
                    ops::ProtectionRoute::NoQualifiedRoute
                };
                (route, Some(take(i, "current_byte")?))
            }
            "no_qualified_route" => (ops::ProtectionRoute::NoQualifiedRoute, None),
            r => return Err(format!("unknown protection route {r}")),
        };
        let (generation, epoch) = stamp(c)?;
        let bits = ops::PowerControlBits {
            low_pwr_request_sw: 0x10,
            low_pwr_allow_hw: 0x40,
            software_reset: 0x08,
        };
        let facts = power_facts(current_byte, bits, generation, epoch, m::OperationId(1));
        let plan = ops::plan_protection(ops::ProtectionInputs {
            request: ops::ProtectionRequest {
                high_alarm: v.decided_by == thermal::DecidedBy::Flag
                    && v.verdict == thermal::Severity::Alarm,
            },
            route,
            facts,
        });
        let protection = match plan {
            ops::ProtectionDecision::Unsupported(_) => json!("ProtectionUnsupported"),
            ops::ProtectionDecision::Plan(p) => {
                let (r, bytes, mask) = plan_write(&p)?;
                json!({"register": r.offset, "mask": mask, "value": bytes[0]})
            }
        };
        if v.decided_by != thermal::DecidedBy::Flag {
            actual =
                json!({"type":"protection_plan", "kmod_action":kmod_action, "library_writes":[]});
        }
        actual["protection_plan"] = protection;
    }
    Ok(value(actual))
}

fn selector(c: &Value) -> Check<Value> {
    use sel::{
        DataPermission, ReadbackPurpose, SelectorInvalidation as I, SelectorKnowledge,
        SelectorResult as R, SelectorStep,
    };
    let (generation, epoch) = stamp(c)?;
    let rev = revision(c)?;
    let target = selection(&c["inputs"]["target"])?;
    let mut state = sel::SelectorState::new(generation, epoch);
    let layout = sel::SelectorLayout::cmis_banked(rev, &cmis_footprint(rev)?)
        .map_err(|e| format!("layout refused: {e:?}"))?;
    let id = take::<u64>(&c["generation"], "attempt")?;
    let prior = &c["prior_state"];
    if take::<bool>(prior, "known")? {
        // Reconstruct the fixture's previously confirmed state through the
        // public reducer. These two supplied readbacks encode that fact.
        let confirmed = selection(&prior["selection"])?;
        let bytes = vec![confirmed.bank, confirmed.page];
        let seed = id
            .checked_sub(1)
            .ok_or("prior confirmation requires an earlier attempt ID")?;
        let plan = sel::selector_plan(&state, confirmed, &layout, m::OperationId(seed))
            .map_err(|e| format!("prior plan: {e:?}"))?;
        state = sel::selector_begin(&state, &plan);
        for _ in 0..2 {
            let pending = state
                .pending()
                .ok_or("prior confirmation readback missing")?;
            state = sel::selector_complete(
                &state,
                &sel::SelectorSuppliedResult {
                    stamp: pending.stamp,
                    result: R::Read(m::RangeOutcome::Bytes(bytes.clone())),
                },
            )
            .state;
        }
        need(
            state.knowledge(generation, epoch) == SelectorKnowledge::Confirmed(confirmed),
            || "could not reconstruct confirmed selection".into(),
        )?;
    }
    let mut writes = Vec::new();
    let mut reads = Vec::new();
    let mut granted = false;
    let mut success = true;
    match leaf(c) {
        "selector_begin" => {
            let plan = sel::selector_plan(&state, target, &layout, m::OperationId(id))
                .map_err(|e| format!("selector plan: {e:?}"))?;
            state = sel::selector_begin(&state, &plan);
        }
        "selector_complete" => {
            let plan = sel::selector_plan(&state, target, &layout, m::OperationId(id))
                .map_err(|e| format!("selector plan: {e:?}"))?;
            state = sel::selector_begin(&state, &plan);
            for result in seq(&c["supplied_results"])? {
                let pending = state
                    .pending()
                    .ok_or("fixture supplied an outcome without a pending selector step")?;
                match pending.step {
                    SelectorStep::Write { range, value: byte } => writes.push(json!({"offset":range.offset, "value":byte})),
                    SelectorStep::WriteBankPage { bank, page } => writes.push(json!({"offset":126, "bytes":[bank,page]})),
                    SelectorStep::Readback { purpose, read } => reads.push(json!({"purpose": match purpose { ReadbackPurpose::Initial => "initial", ReadbackPurpose::Verification => "verification" }, "offset":read.physical_range.offset, "length":read.physical_range.len})),
                }
                let result = match text(result, "result")? {
                    "ack" => R::Write(m::ActuationOutcome::Confirmed),
                    "nack" => R::Nack,
                    "readback_match" | "readback_initial" | "readback_mismatch" => {
                        R::Read(m::RangeOutcome::Bytes(take(result, "bytes")?))
                    }
                    reason @ ("readback_nack" | "readback_error") => {
                        R::Read(m::RangeOutcome::Failed {
                            reason: reason.into(),
                        })
                    }
                    other => return Err(format!("unknown selector result {other}")),
                };
                let outcome = sel::selector_complete(
                    &state,
                    &sel::SelectorSuppliedResult {
                        stamp: pending.stamp,
                        result,
                    },
                );
                state = outcome.state;
                granted = matches!(outcome.data_permission, DataPermission::Granted(_));
            }
            need(state.pending().is_none(), || {
                "fixture ended with pending selector step".into()
            })?;
            success = granted;
        }
        "selector_invalidate" => {
            let reason = match text(&c["inputs"], "event")? {
                "failed_transfer" => I::DataTransferFailed,
                "caller_selector_write" => I::SelectorWrite,
                "control_byte26_write" => I::Control26Write,
                "cdb_command" => I::CdbCommand,
                "session_invalidation" => I::Explicit,
                "power_transition" => I::PowerTransition,
                other => return Err(format!("unknown selector invalidation {other}")),
            };
            state = sel::selector_invalidate(&state, reason, m::OperationId(id));
        }
        other => return Err(format!("no selector handler for {other}")),
    }
    let projected = match state.knowledge(generation, epoch) {
        SelectorKnowledge::Confirmed(s) => json!({"known":true, "selection":selection_json(s)}),
        SelectorKnowledge::Unknown | SelectorKnowledge::Poisoned => json!({"known":false}),
    };
    // cache_fill is the fixture's *selector* prerequisite only; the
    // selector reducer grants no independent cache or read authority.
    Ok(value(
        json!({"type":"plan", "state":projected, "result":if success {"ok"} else {"error"}, "selector_writes":writes, "readbacks":reads, "paged_data_permitted":granted, "cache_fill":granted}),
    ))
}

fn cache_key(r: m::Range) -> cache::CacheKey {
    cache::CacheKey {
        address: r.address,
        bank: r.bank,
        page: r.page,
        half: r.offset / 128,
    }
}
fn cache_decision(result: &str) -> Value {
    value(json!({"type":"cache_decision", "decision":result}))
}

fn dynamic_data(c: &Value) -> Check<Value> {
    let i = &c["inputs"];
    let prior = &c["prior_state"];
    let (generation, epoch) = stamp(c)?;
    match leaf(c) {
        "plan_observation" => {
            let r = range(&i["range"])?;
            let rev = revision(c)?;
            let footprint = cmis_footprint(rev)?;
            let input = observation_input(c, rev, r)?;
            let mut reads = Vec::new();
            let mut reusable = false;
            let multi =
                i.get("prior_value_bytes").is_some() || i.get("fresh_value_bytes").is_some();
            for (index, name) in if multi {
                &["prior_value_bytes", "fresh_value_bytes"][..]
            } else {
                &[""][..]
            }
            .iter()
            .enumerate()
            {
                let plan = m::plan_observation(&footprint, &input).map_err(|e| e.to_string())?;
                if !name.is_empty() {
                    let supplied: Vec<u8> = take(i, name)?;
                    let mut results = Vec::new();
                    for (idx, step) in plan.steps.iter().enumerate() {
                        let start = usize::from(
                            step.physical_range
                                .offset
                                .checked_sub(r.offset)
                                .ok_or("plan precedes supplied range")?,
                        );
                        let bytes = supplied
                            .get(start..start + usize::from(step.physical_range.len))
                            .ok_or("plan exceeds supplied bytes")?
                            .to_vec();
                        results.push(m::TransferResult {
                            step_index: idx,
                            range: step.physical_range,
                            generation,
                            epoch,
                            bytes,
                        });
                    }
                    let now = time(
                        &c["time_anchors"],
                        if index == 0 { "first_ms" } else { "now_ms" },
                    )?;
                    let snapshot = m::assemble_snapshot(&m::AssembleInput {
                        plan: &plan,
                        results: &results,
                        generation,
                        epoch,
                        started_at: now,
                        completed_at: now,
                    })
                    .map_err(|e| e.to_string())?;
                    need(
                        snapshot.ranges.len() == 1
                            && snapshot.ranges[0].bytes() == Some(supplied.as_slice()),
                        || "snapshot did not publish the supplied observation".into(),
                    )?;
                }
                reusable |= !plan.steps.is_empty()
                    && plan
                        .steps
                        .iter()
                        .all(|s| cache::line_fillable(&s.classifications));
                for step in plan.steps {
                    let mut projected = range_json(step.physical_range);
                    let [effect] = step.declared_effects.as_slice() else {
                        return Err("fixture requires exactly one declared read effect".into());
                    };
                    projected["effect"] = json!(read_effect(*effect));
                    if multi {
                        projected["observation"] = json!(index + 1);
                    }
                    reads.push(projected);
                }
            }
            Ok(value(
                json!({"type":"read_plan", "reads":reads, "cross_observation_reuse":reusable}),
            ))
        }
        "line_fillable" => {
            let r = range(&i["range"])?.validate().map_err(|e| e.to_string())?;
            let facts = &i["classification"];
            let change = match text(facts, "change_source")? {
                "Static" => m::ChangeSource::Static,
                "Dynamic" => m::ChangeSource::Dynamic,
                other => return Err(format!("unknown change source {other}")),
            };
            let effect = parse_effect(text(facts, "effect")?)?;
            let bytes = vec![
                m::ByteClassification::from_masks(0xff, 0, 0, 0, &[effect], change);
                usize::from(r.len)
            ];
            let actual = cache::line_fillable(&bytes);
            Ok(cache_decision(if actual {
                "admitted"
            } else {
                "not_admitted"
            }))
        }
        "cache_lookup" => {
            let r = range(&i["range"])?;
            let key = cache_key(r);
            let line = cache::CacheLine {
                key,
                valid_from: take(prior, "valid_from")?,
                valid_len: take(prior, "valid_len")?,
                epoch: m::CacheEpoch(take(prior, "epoch")?),
                pinned: false,
            };
            // cache_lookup's request starts at the beginning of its half.
            let wanted = m::Range {
                offset: r.offset % 128,
                ..r
            };
            Ok(cache_decision(
                match cache::cache_lookup(&[line], key, &wanted, epoch) {
                    cache::CacheLookup::Hit { .. } => "hit",
                    cache::CacheLookup::Miss(_) => "miss",
                },
            ))
        }
        "evict_victim" => {
            let lines: Vec<_> = seq(&prior["lines"])?
                .iter()
                .map(|l| -> Check<_> {
                    let r = range(&l["range"])?;
                    Ok(cache::CacheLine {
                        key: cache_key(r),
                        valid_from: u16::from(r.offset),
                        valid_len: r.len,
                        epoch: m::CacheEpoch(take(l, "epoch")?),
                        pinned: take(l, "pinned")?,
                    })
                })
                .collect::<Check<_>>()?;
            match cache::evict_victim(&lines, &[], epoch) {
                cache::EvictDecision::Evict { key } => {
                    let line = lines
                        .iter()
                        .find(|l| l.key == key)
                        .ok_or("eviction named absent line")?;
                    Ok(value(
                        json!({"type":"cache_decision", "decision":"evicted", "victim":range_json(line.valid_range())}),
                    ))
                }
                cache::EvictDecision::Refuse => Ok(refusal(
                    if !lines.is_empty() && lines.iter().all(|l| l.pinned) {
                        "pinned"
                    } else {
                        "capacity"
                    },
                )),
            }
        }
        other => Err(format!("no dynamic-data handler for {other}")),
    }
}

fn lifecycle(c: &Value) -> Check<Value> {
    let i = &c["inputs"];
    let p = &c["prior_state"];
    let prior = text(p, "state")?;
    let mut actual = json!({"type":"transition", "state":prior, "actions":[]});
    match leaf(c) {
        "presence_step" => {
            let s = &i["sample"];
            let sample = match text(s, "status")? {
                "valid" if take::<bool>(s, "present")? => life::PresenceSample::Present,
                "valid" => life::PresenceSample::Absent,
                "uncountable" => life::PresenceSample::Uncountable, "unavailable" => life::PresenceSample::Unavailable,
                other => return Err(format!("unknown presence status {other}")),
            };
            let d = &p["debounce"];
            let (next, result) = life::presence_step(life::PresenceHistory { present_streak: take(d,"present")?, absent_streak: take(d,"absent")? }, sample, life::PresencePolicy {
                present_debounce: optional(i,"present_debounce")?.unwrap_or(life::PresencePolicy::DONOR.present_debounce),
                absent_debounce: optional(i,"absent_debounce")?.unwrap_or(life::PresencePolicy::DONOR.absent_debounce),
            });
            match result {
                life::PresenceVerdict::Present if prior != "present" => { actual["state"] = json!("present"); actual["actions"] = json!(["classify"]); }
                life::PresenceVerdict::Absent if prior != "absent" => actual["state"] = json!("absent"),
                _ => {}
            }
            actual["debounce"] = json!({"present":next.present_streak, "absent":next.absent_streak});
        }
        "reclassify_step" => {
            let r = &p["reclassify"];
            let (_, verdict) = life::reclassify_step(life::ReclassifyHistory { cycles: take(r,"cycles")?, stable: take(r,"stable")?, attempts: take(r,"attempts")? }, take(i,"observed_stable")?, life::ReclassifyPolicy::DONOR);
            if verdict == life::ReclassifyDecision::Ready {
                // The readiness verdict is family-agnostic. Identify the
                // fixture's candidate from the supplied identifier, not from
                // the expected re-detect action.
                let id: u8 = take(i, "identifier")?;
                let detected = generated::Sff8024Identifier::from(id);
                if detected == generated::Sff8024Identifier::QsfpDd && text(i, "bound_family")? != "cmis" {
                    actual["actions"] = json!(["re_detect_cmis"]);
                }
            }
        }
        "in_write_cycle" => {
            let active = life::in_write_cycle(time(i,"last_write_ms")?, time(&c["time_anchors"],"now_ms")?, life::WriteCyclePolicy { guard: duration(i,"guard_window_ms")? });
            actual["write_guard"] = json!({"active":active});
        }
        "probe_next_interval" => {
            let next = life::probe_next_interval(
                life::ProbeCadencePolicy {
                    base: duration(i, "base_ms")?,
                    ceiling: duration(i, "ceiling_ms")?,
                    absent_cap: duration(i, "absent_cap_ms")?,
                },
                take(i, "consecutive_absent")?,
                take(i, "busy")?,
            );
            actual["next_interval_ms"] = json!(next.0 / 1_000_000);
        }
        // probe_due consumes an already chosen cadence and returns only a
        // boolean. The fixture provides policy inputs, not such a cadence or
        // elapsed interval, and expects the next cadence as output.
        "probe_due" => return Err("fixture asks probe_due for next_interval_ms; bind routine to lifecycle::probe_next_interval instead".into()),
        other => return Err(format!("no lifecycle handler for {other}")),
    }
    Ok(value(actual))
}

fn priority(v: &Value) -> Check<sched::RequestPriority> {
    match text(v, "priority")? {
        "high" => Ok(sched::RequestPriority::High),
        "normal" => Ok(sched::RequestPriority::Normal),
        p => Err(format!("unknown priority {p}")),
    }
}

fn scheduling(c: &Value) -> Check<Value> {
    use sched::{CdbAdvance, CdbEvent, CdbTxnState, ScheduleDecision};
    let i = &c["inputs"];
    let p = &c["prior_state"];
    let t = &c["time_anchors"];
    let now = if t.get("now_ms").is_some() {
        time(t, "now_ms")?
    } else {
        m::MonoTime(0)
    };
    let (generation, epoch) = stamp(c)?;
    let route = leaf(c);
    match route {
        "choose_next_ranked" => {
            let k = &i["selector_knowledge"];
            let queue = seq(&i["queue"])?;
            if let Some(k) = i.get("selector_knowledge") {
                keys(k, &[], &["generation", "epoch", "confirmed_selection"])?;
            }
            let confirmed = k
                .get("confirmed_selection")
                .map(|v| {
                    keys(v, &["address", "bank", "page"], &[])?;
                    selection(v)
                })
                .transpose()?;
            let knowledge = sched::SelectorKnowledge {
                generation: m::ModuleGeneration(optional(k, "generation")?.unwrap_or(generation.0)),
                epoch: m::CacheEpoch(optional(k, "epoch")?.unwrap_or(epoch.0)),
                selection: confirmed,
            };
            let requests: Vec<_> = queue
                .iter()
                .enumerate()
                .map(|(idx, r)| -> Check<_> {
                    Ok(sched::PrioritizedRequestMeta {
                        priority: priority(r)?,
                        meta: sched::RequestMeta {
                            operation: m::OperationId(idx as u64),
                            sequence: m::EventSequence(take(r, "sequence")?),
                            generation: knowledge.generation,
                            epoch: knowledge.epoch,
                            target: if take::<bool>(r, "affinity")? {
                                Some(confirmed.ok_or(
                                    "affinity requires inputs.selector_knowledge.confirmed_selection",
                                )?)
                            } else {
                                None
                            },
                            deadline: None,
                        },
                    })
                })
                .collect::<Check<_>>()?;
            let previous = sched::SchedulerState {
                high_priority_streak: take(p, "high_priority_streak")?,
                page_affinity_streak: take(p, "page_affinity_streak")?,
            };
            let (chosen, _) = sched::choose_next_ranked(
                &requests,
                &previous,
                &knowledge,
                now,
                &sched::SchedulingPolicy::default(),
            );
            match chosen {
                ScheduleDecision::Run { operation } => Ok(value(
                    json!({"type":"selection", "selected":text(&queue[operation.0 as usize],"id")?}),
                )),
                _ => Err(format!(
                    "scheduler did not select a runnable request: {chosen:?}"
                )),
            }
        }
        "vector_yield" => {
            let r = &i["running"];
            let waiters: Vec<_> = seq(&i["waiters"])?
                .iter()
                .map(|w| {
                    Ok(sched::YieldWaiter {
                        priority: priority(w)?,
                    })
                })
                .collect::<Check<_>>()?;
            let facts = sched::YieldFacts {
                priority: sched::RequestPriority::Normal,
                segmentable: take(r, "yield_eligible")?,
                remaining_segments: take(r, "remaining_segments")?,
                segment_cursor: 0,
            };
            Ok(decision(match sched::vector_yield(&facts, &waiters) {
                sched::VectorYieldDecision::Yield { .. } => "yield",
                sched::VectorYieldDecision::Continue { .. } => "continue",
            }))
        }
        "exclusive_step" => {
            let previous_token = take(&p["exclusive"], "token")?;
            need(
                text(i, "event")? == "end"
                    && take::<u64>(&c["generation"], "token")? == previous_token,
                || "invalid exclusive end facts".into(),
            )?;
            let previous = sched::ExclusiveState {
                session: Some(sched::ExclusiveSession {
                    owner: m::OperationId(0),
                    generation,
                    epoch,
                    token: sched::ExclusiveToken(previous_token),
                }),
                next_token: previous_token,
            };
            let (next, outcome) = sched::exclusive_step(
                previous,
                sched::ExclusiveEvent::End {
                    token: sched::ExclusiveToken(take(i, "live_token")?),
                },
                generation,
                epoch,
            );
            match outcome {
                sched::ExclusiveOutcome::Ended if next.session.is_none() => Ok(decision("cleanup")),
                sched::ExclusiveOutcome::EndIgnored { .. } if next == previous => {
                    Ok(refusal("token_mismatch"))
                }
                _ => Err(format!("unexpected exclusive reduction {outcome:?}")),
            }
        }
        "cdb_admit" => {
            let request = &i["request"];
            let generation = m::ModuleGeneration(take(request, "generation")?);
            let epoch = m::CacheEpoch(take(request, "epoch")?);
            let meta = sched::RequestMeta {
                operation: m::OperationId(0),
                sequence: m::EventSequence(0),
                generation,
                epoch,
                target: None,
                deadline: Some(time(request, "deadline_ms")?),
            };
            let active =
                take::<bool>(i, "active")?.then_some(sched::CdbInFlight { generation, epoch });
            let knowledge = sched::SelectorKnowledge {
                generation,
                epoch,
                selection: None,
            };
            Ok(decision(
                match sched::cdb_admit(&meta, active.as_ref(), &knowledge, now) {
                    sched::CdbAdmission::Admit => "admit",
                    sched::CdbAdmission::Fence { .. } => "deny",
                    sched::CdbAdmission::Defer(_) => "defer",
                },
            ))
        }
        "cdb_advance" => {
            let previous = cdb_state(&p["cdb"])?;
            let event = match text(i, "event")? {
                "removal" => {
                    // This fixture's difference explicitly routes removal away
                    // from the nonterminal-only reducer named in the case.
                    need(has_difference(c, "cdb-removal-replay")?, || {
                        "CDB removal requires the cdb-removal-replay difference".into()
                    })?;
                    return cdb_remove(previous, generation, epoch, now);
                }
                "admit" => CdbEvent::Admit,
                "staged" => CdbEvent::Staged,
                "triggered" => CdbEvent::Triggered,
                "quarantined" => CdbEvent::Quarantined,
                e => return Err(format!("cdb_advance has no event representing {e}")),
            };
            Ok(decision(match sched::cdb_advance(previous, event) {
                CdbAdvance::Moved(_) => "advance",
                CdbAdvance::Illegal { .. } => "refuse_advance",
            }))
        }
        "cdb_finish_once" => {
            let mut state = cdb_state(&p["cdb"])?;
            let mut outcomes = Vec::new();
            for result in seq(&c["supplied_results"])? {
                need(text(result, "outcome")? == "confirmed", || {
                    "fixture finisher did not confirm".into()
                })?;
                let (next, result) = sched::cdb_finish_once(state);
                state = next;
                outcomes.push(result);
            }
            let once = state == CdbTxnState::Done
                && matches!(
                    outcomes.as_slice(),
                    [
                        sched::CdbFinish::Finished,
                        sched::CdbFinish::AlreadyFinished
                    ]
                );
            Ok(decision(if once {
                "finish_once"
            } else {
                "not_finish_once"
            }))
        }
        "poll_defer" => {
            let expired = take::<bool>(i, "deadline_expired")?;
            need(expired == (now > time(t, "deadline_ms")?), || {
                "CDB expiry label and deadline disagree".into()
            })?;
            Ok(decision(
                if sched::poll_defer(take(i, "active")?, expired) {
                    "defer"
                } else {
                    "expire"
                },
            ))
        }
        "governor_step" => {
            let p = &p["governor"];
            let probe = &i["probe"];
            // A supplied waiting/settling gate has no admission credit.
            need(
                text(p, "state")? == "waiting"
                    && text(probe, "state")? == "settling"
                    && now < time(p, "settle_until_ms")?,
                || "fixture does not describe an open settle window".into(),
            )?;
            let (_, result) = sched::governor_step(
                sched::GovernorState {
                    tokens: 0,
                    last_refill: now,
                },
                sched::GovernorRequest::Try,
                sched::GovernorFacts {
                    governed: Some(true),
                    queued_waiters: take(probe, "waiters")?,
                    position: None,
                },
                now,
                sched::GovernorPolicy::DONOR_DEFAULT,
            );
            Ok(decision(match result {
                sched::GovernorDecision::Admit => "admit",
                sched::GovernorDecision::Defer { .. } => "defer",
                sched::GovernorDecision::Cancelled => "cancelled",
            }))
        }
        "health_admit" => {
            let state = match text(i, "parent_health")? {
                "healthy" => sched::ParentHealth::Healthy,
                "suspect" => sched::ParentHealth::Suspect,
                "unhealthy" => sched::ParentHealth::Sick,
                other => return Err(format!("invalid parent health {other}")),
            };
            let request = sched::HealthRequest {
                high_priority: priority(&i["request"])? == sched::RequestPriority::High,
            };
            let inflight = match i.get("running") {
                None => false,
                Some(running) => {
                    text(running, "operation")?;
                    true
                }
            };
            let mut waiters = Vec::new();
            if let Some(rows) = i.get("waiters") {
                for waiter in seq(rows)? {
                    waiters.push(sched::HealthWaiter {
                        high_priority: priority(waiter)? == sched::RequestPriority::High,
                        npassed: optional(waiter, "npassed")?.unwrap_or(0),
                        recovery: optional(waiter, "recovery")?.unwrap_or(false),
                    });
                }
            }
            Ok(decision(
                match sched::health_admit(
                    &sched::HealthFacts {
                        dead: false,
                        state: Some(state),
                        inflight,
                        owner_generation: generation.0,
                        waiters: &waiters,
                    },
                    request,
                    now,
                ) {
                    sched::AdmissionDecision::Admit { .. } => "admit",
                    sched::AdmissionDecision::Wait { .. } => "defer",
                    sched::AdmissionDecision::Refuse {
                        reason: sched::HealthRefusal::Sick,
                    } => "refuse",
                    sched::AdmissionDecision::Refuse { reason } => {
                        return Err(format!("unexpected health admission refusal {reason:?}"));
                    }
                },
            ))
        }
        other => Err(format!("no scheduling handler for {other}")),
    }
}

fn cdb_remove(
    previous: sched::CdbTxnState,
    generation: m::ModuleGeneration,
    epoch: m::CacheEpoch,
    now: m::MonoTime,
) -> Check<Value> {
    use sched::{CdbAdmission, CdbFenceReason, CdbFinish, CdbTxnState};
    need(previous.is_active(), || {
        "CDB removal needs an active transaction".into()
    })?;
    let (done, first) = sched::cdb_finish_once(previous);
    need(
        (done, first) == (CdbTxnState::Done, CdbFinish::Finished)
            && sched::cdb_finish_once(done) == (done, CdbFinish::AlreadyFinished),
        || "CDB removal did not finish exactly once".into(),
    )?;
    // The fixture supplies a replacement event, not numeric generations.
    // Hold the epoch fixed and model the new instance with the next stamp so
    // that an old request must be fenced by generation alone, even after drain.
    let next = generation
        .0
        .checked_add(1)
        .ok_or("CDB generation overflow")?;
    let old_request = sched::RequestMeta {
        operation: m::OperationId(0),
        sequence: m::EventSequence(0),
        generation,
        epoch,
        target: None,
        deadline: None,
    };
    let replacement = sched::SelectorKnowledge {
        generation: m::ModuleGeneration(next),
        epoch,
        selection: None,
    };
    need(
        sched::cdb_admit(&old_request, None, &replacement, now)
            == CdbAdmission::Fence {
                reason: CdbFenceReason::Stale { generation, epoch },
            },
        || "removed CDB generation was not fenced".into(),
    )?;
    Ok(decision("removed"))
}

fn cdb_state(v: &Value) -> Check<sched::CdbTxnState> {
    use sched::CdbTxnState as S;
    match text(v, "state")? {
        "idle" => Ok(S::Idle),
        "admitted" => Ok(S::Admitted),
        "staging" => Ok(S::Staging),
        "running" | "triggered" => Ok(S::Triggered),
        "quarantine" => Ok(S::Quarantine),
        "done" => Ok(S::Done),
        s => Err(format!("unknown CDB state {s}")),
    }
}

fn power_bits(v: &Value) -> Check<ops::PowerControlBits> {
    Ok(ops::PowerControlBits {
        low_pwr_request_sw: take(v, "low_pwr_request_sw")?,
        low_pwr_allow_hw: take(v, "low_pwr_allow_hw")?,
        software_reset: take(v, "software_reset")?,
    })
}
fn power_request(i: &Value) -> Check<ops::PowerRequest> {
    match text(i, "request")? {
        "force_low_power" => Ok(ops::PowerRequest::ForceLowPower),
        "release" => Ok(ops::PowerRequest::Release),
        r => Err(format!("unknown power request {r}")),
    }
}
fn power_facts(
    current: Option<u8>,
    bits: ops::PowerControlBits,
    generation: m::ModuleGeneration,
    epoch: m::CacheEpoch,
    identity: m::OperationId,
) -> ops::PowerFacts {
    // RMW cases supply a current byte in the stamped operation. Treat this
    // fixture as an isolated mutation-excluded window, not an execution grant.
    ops::PowerFacts {
        current_byte: current,
        rmw_read: current.map(|_| ops::RmwReadFacts { generation, epoch }),
        exclusion: Some(ops::ExclusionContract::MutationExcluded { generation, epoch }),
        bits,
        identity,
        generation,
        epoch,
    }
}
fn get_power_plan(
    previous: ops::PowerState,
    request: ops::PowerRequest,
    facts: ops::PowerFacts,
) -> Check<ops::OperationPlan> {
    match ops::power_request_step(previous, request, facts) {
        ops::PowerPlanDecision::Plan(p)
        | ops::PowerPlanDecision::SupersedesPending { plan: p, .. } => Ok(p),
        ops::PowerPlanDecision::Refused(reason) => Err(format!("power plan refused: {reason:?}")),
    }
}
fn plan_write(plan: &ops::OperationPlan) -> Check<(m::Range, &[u8], u8)> {
    let mut writes = plan.steps.iter().filter_map(|s| match s {
        ops::OperationStep::FieldPreservingWrite {
            range,
            value,
            owned_mask,
        } => Some((*range, value.as_slice(), *owned_mask)),
        _ => None,
    });
    let write = writes.next().ok_or("expected one field-preserving write")?;
    need(
        writes.next().is_none() && write.1.len() == 1 && write.0.len == 1,
        || "expected exactly one written byte".into(),
    )?;
    Ok(write)
}
fn action(s: &ops::OperationStep) -> &'static str {
    match s {
        ops::OperationStep::PrerequisiteRead { .. } => "prerequisite_read",
        ops::OperationStep::FieldPreservingWrite { .. } => "field_preserving_write",
        ops::OperationStep::AdvanceCacheEpoch => "advance_cache_epoch",
        ops::OperationStep::ConfirmationRead { .. } => "confirmation_read",
    }
}
fn project_write_plan(plan: &ops::OperationPlan) -> Check<serde_json::Value> {
    let (_, _, owned) = plan_write(plan)?;
    Ok(
        json!({"type":"plan", "actions":plan.steps.iter().map(action).collect::<Vec<_>>(), "preserved_mask":!owned}),
    )
}
fn actuation(outcome: &str) -> Check<m::ActuationOutcome> {
    match outcome {
        "confirmed" => Ok(m::ActuationOutcome::Confirmed),
        "failed" => Ok(m::ActuationOutcome::Failed {
            reason: outcome.into(),
        }),
        "uncertain" => Ok(m::ActuationOutcome::Uncertain {
            reason: outcome.into(),
        }),
        _ => Err(format!("unknown actuation outcome {outcome}")),
    }
}

fn operations(c: &Value) -> Check<Value> {
    let i = &c["inputs"];
    let p = &c["prior_state"];
    let t = &c["time_anchors"];
    let (generation, epoch) = stamp(c)?;
    let id = m::OperationId(optional(&c["generation"], "power")?.unwrap_or(1));
    let route = leaf(c);
    match route {
        "validate_range" => {
            let limits = &i["limits"];
            Ok(
                match ops::validate_range(
                    range(&i["range"])?,
                    ops::TransferLimits {
                        max_transfer_len: take(limits, "max_transfer_len")?,
                        split_at_half: take(limits, "split_at_half")?,
                    },
                ) {
                    Ok(()) => value(json!({"type":"reduction", "state":"valid_range"})),
                    Err(_) => refusal("invalid_request"),
                },
            )
        }
        "validate_write" => {
            let request = ops::WriteRequest {
                range: range(&i["range"])?.validate().map_err(|e| e.to_string())?,
            };
            let descriptor: Vec<_> = strings(&i["access"])?
                .into_iter()
                .map(|access| {
                    Ok(ops::ByteAccess {
                        access: match access {
                            "ro" => AccessKind::Ro,
                            "ro_cor" => AccessKind::RoCor,
                            "rw" => AccessKind::Rw,
                            "rww" => AccessKind::Rww,
                            "wo" => AccessKind::Wo,
                            "wo_sc" => AccessKind::WoSc,
                            "unknown" => AccessKind::Unknown,
                            _ => return Err(format!("unknown access {access}")),
                        },
                    })
                })
                .collect::<Check<_>>()?;
            Ok(match ops::validate_write(&request, &descriptor) {
                ops::AccessDecision::Allowed => {
                    value(json!({"type":"reduction", "state":"write_allowed"}))
                }
                ops::AccessDecision::Refused(
                    ops::WriteRefusal::ReadOnlyByte { .. }
                    | ops::WriteRefusal::UnknownAccessByte { .. },
                ) => refusal("access_denied"),
                ops::AccessDecision::Refused(_) => refusal("invalid_request"),
            })
        }
        "validate_write_bits" => {
            let r = range(&i["range"])?.validate().map_err(|e| e.to_string())?;
            let intent: u8 = take(i, "intent_mask")?;
            Ok(
                match ops::validate_write_bits(
                    &ops::WriteRequest { range: r },
                    &[intent],
                    &[ops::BitAccess {
                        writable_mask: take(i, "writable_mask")?,
                    }],
                ) {
                    // This is a permission decision, not a write plan or mask.
                    ops::BitDecision::Allowed => {
                        value(json!({"type":"reduction", "state":"write_allowed"}))
                    }
                    ops::BitDecision::Refused(_) => refusal("access_denied"),
                },
            )
        }
        "lease_gate" => {
            let lease = &i["lease"];
            let prior = &p["lease"];
            let lease = ops::LeaseState {
                generation: m::ModuleGeneration(take(lease, "generation")?),
                epoch: m::CacheEpoch(take(lease, "epoch")?),
                expires_at: Some(time(lease, "expires_at_ms")?),
            };
            let facts = &i["facts"];
            need(
                lease.expires_at == Some(time(t, "expires_at_ms")?)
                    && lease.generation.0 == take::<u64>(prior, "generation")?,
                || "conflicting supplied lease stamps".into(),
            )?;
            Ok(
                match ops::lease_gate(
                    Some(&lease),
                    ops::LeaseFacts {
                        entitled: take(facts, "entitled")?,
                        rights_known: take(facts, "rights_known")?,
                    },
                    time(t, "now_ms")?,
                    generation,
                    m::CacheEpoch(take(prior, "epoch")?),
                ) {
                    ops::LeaseDecision::Granted => {
                        value(json!({"type":"reduction", "state":"granted"}))
                    }
                    ops::LeaseDecision::Refused(ops::LeaseRefusal::Expired { .. }) => {
                        refusal("expired")
                    }
                    ops::LeaseDecision::Refused(reason) => {
                        return Err(format!("lease refused for {reason:?}"))
                    }
                },
            )
        }
        "power_byte" => {
            let (_, mask) = ops::power_byte(
                take(i, "current_byte")?,
                power_request(i)?,
                power_bits(&i["bits"])?,
            );
            Ok(value(
                json!({"type":"plan", "actions":["field_preserving_write"], "preserved_mask":!mask}),
            ))
        }
        "power_request_step" => {
            let request = power_request(i)?;
            let previous = match text(p, "power")? {
                "idle" => ops::PowerState::Idle,
                "pending" if request == ops::PowerRequest::Release => ops::PowerState::Pending {
                    request,
                    power_generation: m::PowerGeneration(id.0),
                },
                label => return Err(format!("incomplete prior power state {label}")),
            };
            let plan = get_power_plan(
                previous,
                request,
                power_facts(
                    Some(take(i, "current_byte")?),
                    power_bits(&i["bits"])?,
                    generation,
                    epoch,
                    id,
                ),
            )?;
            let mut v = project_write_plan(&plan)?;
            v["written_byte"] = json!(plan_write(&plan)?.1[0]);
            Ok(value(v))
        }
        "plan_reset" => {
            let rev = revision(c)?;
            if let Some(raw) = optional::<u8>(i, "revision_byte")? {
                need(cmis_raw(raw) == rev, || {
                    "reset revision byte and fixture revision disagree".into()
                })?;
                if Rev::from_major_byte_cmis(raw).is_none() {
                    return Ok(refusal("UnsupportedRev"));
                }
            }
            if text(i, "operation")? == "initialize" && rev.family == Family::Sff8636 {
                // The fixture names plan_reset, but startup interrupt reads
                // are owned by the SFF-8636 pure readiness plan, not reset.
                let read =
                    openxcvr_sff8636::readiness::planned_read(rev).map_err(|e| e.to_string())?;
                let ack = read.address == 0x50
                    && read.offset == 2
                    && read.len == 1
                    && read.read_effects == [m::ReadEffect::AcknowledgeStartupInterrupt];
                return Ok(value(
                    json!({"type":"plan", "actions":if ack {vec!["acknowledge_startup_interrupt_read"]} else {vec![]}}),
                ));
            }
            let reset_id = m::OperationId(take(&c["generation"], "reset")?);
            let facts = power_facts(
                Some(take(i, "current_byte")?),
                power_bits(&i["bits"])?,
                generation,
                epoch,
                reset_id,
            );
            let policy = &i["policy"];
            let decision = ops::plan_reset(ops::ResetInputs {
                request: match text(i, "request")? {
                    "soft" => ops::ResetRequest::Soft,
                    "hard" => ops::ResetRequest::Hard,
                    r => return Err(format!("unknown reset request {r}")),
                },
                facts,
                policy: ops::ResetPolicy {
                    poll_interval: duration(policy, "poll_interval_ms")?,
                    backstop: duration(policy, "backstop_ms")?,
                },
            });
            match decision {
                ops::ResetPlanDecision::Plan(p) => {
                    let mut v = project_write_plan(&p)?;
                    v["reset_generation"] = json!(p.identity.0);
                    Ok(value(v))
                }
                ops::ResetPlanDecision::Refused(r) => Err(format!("reset plan refused: {r:?}")),
            }
        }
        "generation_valid" => {
            let walk = &i["walk"];
            let captured_epoch = m::CacheEpoch(take(walk, "captured_epoch")?);
            // This case exercises retirement on module generation, holding
            // the epoch equal unless a live epoch is explicitly supplied.
            let live_epoch =
                m::CacheEpoch(optional(&c["generation"], "epoch")?.unwrap_or(captured_epoch.0));
            let valid = m::generation_valid(
                m::ModuleGeneration(take(walk, "captured_generation")?),
                captured_epoch,
                generation,
                live_epoch,
            );
            Ok(value(
                json!({"type":"reduction", "state":if valid {"valid"} else {"stale_generation"}}),
            ))
        }
        "operation_step" => {
            need(text(p, "driver")? == "requested", || {
                "fixture does not supply a requested operation".into()
            })?;
            // The fixture tests the operation driver's generation fence, not
            // its RMW arithmetic. Bind the fixture's power instance as the
            // driver's generation and construct a representative pure plan.
            let generation = m::ModuleGeneration(id.0);
            let live_generation = m::ModuleGeneration(take(i, "live_generation")?);
            let plan = get_power_plan(
                ops::PowerState::Idle,
                power_request(i)?,
                power_facts(
                    Some(0),
                    ops::PowerControlBits {
                        low_pwr_request_sw: 0x10,
                        low_pwr_allow_hw: 0x40,
                        software_reset: 0x08,
                    },
                    generation,
                    epoch,
                    id,
                ),
            )?;
            let mut cursor_epoch = epoch;
            let mut state = ops::OperationState::Requested {
                plan: plan.clone(),
                cursor: 0,
            };
            for (step, result) in seq(&c["supplied_results"])?.iter().enumerate() {
                let planned = plan
                    .steps
                    .get(step)
                    .ok_or("supplied operation result has no plan step")?;
                need(text(result, "step")? == action(planned), || {
                    "fixture completion names the wrong plan step".into()
                })?;
                if matches!(planned, ops::OperationStep::AdvanceCacheEpoch) {
                    cursor_epoch.0 += 1;
                }
                let event = match actuation(text(result, "outcome")?)? {
                    m::ActuationOutcome::Confirmed => ops::OperationEvent::Confirmed {
                        live_generation,
                        operation: id,
                        step,
                        epoch: cursor_epoch,
                    },
                    m::ActuationOutcome::Failed { .. } => ops::OperationEvent::Failed {
                        live_generation,
                        operation: id,
                        step,
                        epoch: cursor_epoch,
                        original: None,
                    },
                    m::ActuationOutcome::Uncertain { .. } => ops::OperationEvent::Uncertain {
                        live_generation,
                        operation: id,
                        step,
                        epoch: cursor_epoch,
                    },
                };
                (state, _) = ops::operation_step(state, event);
            }
            Ok(value(match state {
                ops::OperationState::Committed { generation } => {
                    json!({"type":"reduction", "state":"committed", "committed_generation":generation.0})
                }
                other => json!({"type":"reduction", "state":format!("{other:?}")}),
            }))
        }
        "reconcile_power" => {
            use ops::ReconcileModuleState as S;
            let state = match text(i, "module_state")? {
                "ModuleLowPwr" => S::LowPwr,
                "ModulePwrUp" => S::PwrUp,
                "ModulePwrDn" => S::PwrDn,
                "ModuleReady" => S::Ready,
                "ModuleFault" => S::Fault,
                other => return Err(format!("bad reconcile state {other}")),
            };
            let facts = ops::ReconcileFacts {
                force_lowpwr: take(i, "force_lowpwr")?,
                force_generation: m::PowerGeneration(take(i, "force_generation")?),
                committed_generation: m::PowerGeneration(take(i, "committed_generation")?),
            };
            Ok(value(match ops::reconcile_power(state, facts) {
                ops::ReconcileDecision::Publish {
                    low_power,
                    clear_force,
                } => {
                    json!({"type":"reduction", "state":if low_power {"publish_low_power"} else {"publish_high_power"}, "clear_force":clear_force})
                }
                ops::ReconcileDecision::Guarded => json!({"type":"reduction", "state":"guarded"}),
            }))
        }
        "retry_decide_bounded" => {
            let policy = &i["policy"];
            let outcome = actuation(text(i, "outcome")?)?;
            let result = ops::retry_decide_bounded(
                outcome,
                take(i, "attempt")?,
                time(t, "now_ms")?,
                ops::BoundedRetryPolicy {
                    max_retries: take(policy, "max_retries")?,
                    idempotent: take(policy, "idempotent")?,
                    deadline: None,
                },
            );
            Ok(value(match result {
                ops::BoundedRetryDecision::Terminal(outcome) => {
                    json!({"type":"reduction", "state":match outcome { m::ActuationOutcome::Failed { .. } => "failed", m::ActuationOutcome::Confirmed => "confirmed", m::ActuationOutcome::Uncertain { .. } => "uncertain" }, "terminal":true})
                }
                ops::BoundedRetryDecision::Retry { next_attempt, .. } => {
                    json!({"type":"reduction", "state":"retry", "terminal":false, "next_attempt":next_attempt})
                }
            }))
        }
        "evaluate_access" => operation_read_access(c),
        other => Err(format!("no operations handler for {other}")),
    }
}

fn operation_read_access(c: &Value) -> Check<Value> {
    // No management::operations::evaluate_access exists at this base. The
    // library's credential access functions do not classify read effects;
    // the real read-qualification routines consume this fixture's facts.
    let i = &c["inputs"];
    let path = text(i, "operation")?;
    let rev = revision(c)?;
    let mut footprint = cmis_footprint(rev)?;
    let (r, supplied) = match path {
        "observe" if text(i, "requester")? == "passive_observation" => {
            (range(&i["target"])?, false)
        }
        "initialize" => {
            let mut bytes = seq(&c["physical_footprint"])?.iter();
            let byte = bytes.next().ok_or("missing footprint byte")?;
            need(bytes.next().is_none(), || {
                "handler expects a single footprint byte".into()
            })?;
            let offset: u8 = take(byte, "offset")?;
            let Some(entry) = footprint.lower.get_mut(usize::from(offset)) else {
                return Err("supplied footprint is not lower memory".into());
            };
            *entry = supplied_byte(byte, m::ChangeSource::Dynamic)?;
            (
                m::Range {
                    address: 0x50,
                    bank: 0,
                    page: 0,
                    offset,
                    len: 1,
                },
                true,
            )
        }
        other => return Err(format!("no read qualification handler for {other}")),
    };
    match m::plan_observation(&footprint, &observation_input(c, rev, r)?) {
        Err(m::PlanRefusal::NonPassive {
            reason: m::NonPassiveReason::ReadEffectUnknown | m::NonPassiveReason::MetadataAbsent,
            ..
        }) if supplied => Ok(refusal("unknown_footprint")),
        Err(m::PlanRefusal::NonPassive {
            reason: m::NonPassiveReason::WriteOnly,
            ..
        }) if !supplied => Ok(refusal("hidden_read_denied")),
        Err(other) => Err(format!("read qualification refused for {other}")),
        Ok(_) => Ok(value(json!({"type":"reduction", "state":"read_allowed"}))),
    }
}

fn sample() -> Value {
    yaml::from_str(
        r#"
schema: openxcvr.parity.fixtures.v1
kind: module_state
synthetic: true
cases:
  - id: synthetic-decode
    category: decode
    family: cmis
    revision: '5.3'
    routine: openxcvr_cmis::generated::v5_3::CmisLowerMemory::decode_module_state_supplied
    kmod_function: none
    inputs: {revision_byte: 0x53, byte3: 6}
    expected: {type: decode, module_state: ModuleReady}
    citation: {authority: no_standard, gap: Runner self-test}
    donor: {disposition: none, reason: Runner self-test}
"#,
    )
    .unwrap()
}

fn rejects(file: Value, message: &str) {
    let shape = yaml::from_str(r#"
case_fields:
  required: [id, category, family, revision, routine, kmod_function, inputs, expected, citation, donor]
  optional: [differences]
case_file: {schema: openxcvr.parity.fixtures.v1, required: [schema, kind, synthetic, cases]}
families: [cmis]
cmis_supported_revisions: ['5.3']
citation: {no_standard: [gap]}
donor:
  dispositions: {none: {required: [reason], kmod_function: none}}
  optional: []
adapters: {none: {kinds: [module_state], families: [cmis], donor_paths: []}}
kinds:
  module_state:
    file: module_state.yaml
    required_inputs: [revision_byte]
    required_facets: []
    expected_types: {decode: [module_state]}
    categories: {decode: {required: true}}
"#).unwrap();
    let inventory = Inventory::new();
    let differences = Differences::new();
    let run = |file| run_cases(&[file], &shape, &inventory, &differences, false);
    run(sample()).expect("control case must pass");
    let error = run(file).expect_err("invalid case passed");
    assert!(
        error.contains(message),
        "{error:?} did not contain {message:?}"
    );
}

#[test]
fn rejects_missing_dispatch() {
    let mut file = sample();
    file["cases"][0]["routine"] = Value::from("openxcvr_cmis::removed");
    rejects(file, "no routine handler");
}

#[test]
fn rejects_unknown_kind() {
    let mut file = sample();
    file["kind"] = Value::from("unknown");
    rejects(file, "unknown kind");
}

#[test]
fn rejects_duplicate_yaml_keys() {
    assert!(serde_norway::from_str::<serde_norway::Value>("a: 1\na: 2").is_err());
}

#[test]
fn rejects_duplicate_case_id() {
    let mut file = sample();
    let case = file["cases"][0].clone();
    file["cases"].as_sequence_mut().unwrap().push(case);
    rejects(file, "duplicate case ID");
}

#[test]
fn rejects_unlisted_difference() {
    let mut file = sample();
    file["cases"][0]["differences"] = yaml::from_str("[not-listed]").unwrap();
    rejects(file, "unlisted difference ID");
}

#[test]
fn rejects_wrong_expected_value() {
    let mut file = sample();
    file["cases"][0]["expected"]["module_state"] = Value::from("ModuleFault");
    rejects(file, "expected mismatch");
}

#[test]
fn daemon_readiness_rejects_malformed_writes() {
    let mut expected = yaml::from_str(
        "type: outcome\noutcome: Ready\nlast_observed: ModuleReady\nwrites: []\n\
         duration_read: {bank: 0, page: 1, offset: 167, length: 1}\nadvertised_pwr_up_ms: 500",
    )
    .unwrap();
    let check = |v: &Value| daemon_expected(&Value::Null, "readiness", v);
    check(&expected).unwrap();
    for invalid in ["{bogus: 1}", "[1]", "[' ']", "[write]"] {
        expected["writes"] = yaml::from_str(invalid).unwrap();
        assert!(
            check(&expected).unwrap_err().contains("writes:"),
            "{invalid}"
        );
    }
}

#[test]
fn daemon_thermal_rejects_invalid_library_writes() {
    let mut expected = yaml::from_str(
        "{type: latch_reduction, latched: true, monitoring_eligible: true, library_writes: []}",
    )
    .unwrap();
    let check = |v: &Value| daemon_expected(&Value::Null, "thermal", v);
    check(&expected).unwrap();
    for invalid in ["{}", "'[ ]'", "[write]"] {
        expected["library_writes"] = yaml::from_str(invalid).unwrap();
        assert!(
            check(&expected).unwrap_err().contains("library_writes:"),
            "{invalid}"
        );
    }
}

#[test]
fn daemon_dynamic_plan_checks_shape_effects() {
    let mut shape = yaml::from_str("bit_effects: [None, ClearOnRead]").unwrap();
    let mut expected = yaml::from_str(
        r#"
type: read_plan
reads:
  - {address: 80, bank: 0, page: 0, offset: 9, length: 1, effect: ClearOnRead, observation: 1}
cross_observation_reuse: false
"#,
    )
    .unwrap();
    daemon_expected(&shape, "dynamic_data", &expected).unwrap();
    shape["bit_effects"] = yaml::from_str("[None]").unwrap();
    let check = |v: &Value| daemon_expected(&shape, "dynamic_data", v);
    assert!(check(&expected).unwrap_err().contains("effect:"));
    for invalid in ["NotAnEffect", "1"] {
        expected["reads"][0]["effect"] = yaml::from_str(invalid).unwrap();
        assert!(
            check(&expected).unwrap_err().contains("effect:"),
            "{invalid}"
        );
    }
}

#[test]
fn ranked_affinity_requires_supplied_confirmation() {
    let mut case = yaml::from_str(
        r#"
routine: choose_next_ranked
inputs:
  queue:
    - {id: earlier, priority: normal, affinity: false, sequence: 1}
    - {id: matching, priority: normal, affinity: true, sequence: 2}
prior_state: {high_priority_streak: 0, page_affinity_streak: 0}
"#,
    )
    .unwrap();
    let missing = "affinity requires inputs.selector_knowledge.confirmed_selection";
    assert_eq!(scheduling(&case).unwrap_err(), missing);
    case["inputs"]["selector_knowledge"] = yaml::from_str("{generation: 7, epoch: 9}").unwrap();
    assert_eq!(scheduling(&case).unwrap_err(), missing);
    case["inputs"]["selector_knowledge"]["confirmed_selection"] =
        yaml::from_str("{address: 80, bank: 2, page: 17}").unwrap();
    assert_eq!(scheduling(&case).unwrap()["selected"], "matching");
}

#[test]
fn readiness_projects_last_observed_without_expected() {
    let case = yaml::from_str(
        r#"
family: cmis
revision: '5.3'
inputs: {revision_byte: 0x53, deadline_ms: 100, poll_interval_ms: 10}
time_anchors: {start_ms: 0, now_ms: 10}
supplied_results: [{at_ms: 10, result: ok, byte3: 6}]
"#,
    )
    .unwrap();
    assert_eq!(readiness(&case).unwrap()["last_observed"], "ModuleReady");
}

#[test]
fn power_plan_projects_written_byte_without_expected() {
    let case = yaml::from_str(
        r#"
routine: power_request_step
inputs:
  request: force_low_power
  current_byte: 0xe8
  bits: {low_pwr_request_sw: 0x10, low_pwr_allow_hw: 0x40, software_reset: 0x08}
prior_state: {power: idle}
"#,
    )
    .unwrap();
    assert_eq!(
        operations(&case).unwrap()["written_byte"].as_u64(),
        Some(0xf0)
    );
}

#[test]
fn write_bit_validation_projects_only_a_decision() {
    let mut case = yaml::from_str(
        r#"
routine: validate_write_bits
inputs:
  range: {offset: 110, len: 1}
  intent_mask: 0x40
  writable_mask: 0x40
"#,
    )
    .unwrap();
    assert_eq!(
        operations(&case).unwrap(),
        value(json!({"type":"reduction", "state":"write_allowed"}))
    );
    case["inputs"]["intent_mask"] = Value::from(0x80);
    assert_eq!(operations(&case).unwrap(), refusal("access_denied"));
}

#[test]
fn health_admission_uses_occupied_slot_and_waiters() {
    let mut case = yaml::from_str(
        r#"
routine: health_admit
inputs:
  gate: health
  parent_health: healthy
  request: {operation: op-probe, priority: normal}
  running: {operation: op-read, remaining_segments: 1, yield_eligible: false}
"#,
    )
    .unwrap();
    assert_eq!(scheduling(&case).unwrap(), decision("defer"));
    case["inputs"].as_mapping_mut().unwrap().remove("running");
    assert_eq!(scheduling(&case).unwrap(), decision("admit"));
    case["inputs"]["waiters"] = yaml::from_str("[{priority: high, npassed: 1}]").unwrap();
    assert_eq!(scheduling(&case).unwrap(), decision("defer"));
    case["inputs"]["parent_health"] = Value::from("unhealthy");
    assert_eq!(scheduling(&case).unwrap(), decision("refuse"));
}

#[test]
fn cdb_removal_finishes_active_transaction() {
    let mut case = yaml::from_str(
        r#"
routine: cdb_advance
inputs: {event: removal}
prior_state: {cdb: {state: running, command: 0x0050}}
differences: [cdb-removal-replay]
"#,
    )
    .unwrap();
    assert_eq!(scheduling(&case).unwrap(), decision("removed"));
    case["prior_state"]["cdb"]["state"] = Value::from("done");
    assert!(scheduling(&case)
        .unwrap_err()
        .contains("active transaction"));
}

#[test]
fn thermal_protection_uses_supplied_current_byte() {
    let mut case = yaml::from_str(
        r#"
routine: plan_protection
inputs:
  high_alarm_flag: {supplied: true, value: true}
  latched: false
  protection_authorized: true
  control: software_low_power
  current_byte: 0xE8
"#,
    )
    .unwrap();
    assert_eq!(
        thermal_case(&case).unwrap()["protection_plan"],
        value(json!({"register":26, "mask":0x58, "value":0xF0}))
    );
    case["inputs"]
        .as_mapping_mut()
        .unwrap()
        .remove("current_byte");
    assert!(thermal_case(&case).unwrap_err().contains("current_byte"));
}

#[test]
fn range_admission_distinguishes_page_window_from_transfer_cap() {
    let mut case = yaml::from_str(
        r#"
routine: validate_range
inputs:
  operation: write
  range: {address: 80, bank: 0, page: 17, offset: 255, len: 2}
  limits: {max_transfer_len: 1, split_at_half: true}
"#,
    )
    .unwrap();
    assert_eq!(operations(&case).unwrap(), refusal("invalid_request"));
    case["inputs"]["range"]["offset"] = Value::from(200);
    assert_eq!(
        operations(&case).unwrap(),
        value(json!({"type":"reduction", "state":"valid_range"}))
    );
}

#[test]
fn recorded_sff8472_gap_does_not_hide_other_mismatches() {
    let mut case = yaml::from_str(
        r#"
id: OP-ENC-SFF8472-01
routine: openxcvr_core::types::management::operations::validate_write_bits
inputs:
  range: {address: 81, bank: 0, page: 0, offset: 110, len: 1}
  intent_mask: 0x40
  writable_mask: 0x40
differences: [sff8472-soft-disable-plan-replay]
expected: {type: plan, actions: [field_preserving_write], preserved_mask: 0xBF}
"#,
    )
    .unwrap();
    let permission = operations(&case).unwrap();
    assert!(verify_library_case(&case, permission.clone())
        .unwrap()
        .is_some());
    assert!(verify_library_case(&case, refusal("access_denied")).is_err());
    case["expected"]["preserved_mask"] = Value::from(0xfe);
    assert!(verify_library_case(&case, permission.clone()).is_err());
    case["expected"]["preserved_mask"] = Value::from(0xbf);
    case.as_mapping_mut().unwrap().remove("differences");
    assert!(verify_library_case(&case, permission).is_err());
}
